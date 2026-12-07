/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The frontend's work, which needs no VM: parsing and compiling programs into an EmbedderProgram, which an embedder may
//! do on any thread, and then turning them into Script and Source Text Module Records on the VM's thread.
//!
//! The functions of a script or module that do not run right away compile on their first call.
//!
//! Tokenizing source text for syntax highlighting, and finding the positions of a source where a debugger can stop,
//! need no VM either.

use std::rc::Rc;

use crate::ast::ProgramType;
use crate::compile::{
    CompiledProgram, ParsedProgram, compile_module, compile_parsed_program_off_thread, compile_script, parse,
};
use crate::gc::foreign::ForeignCellSlot;
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::parser_error::ParserError;
use crate::runtime::realm::Realm;
use crate::runtime::source_text_module::SourceTextModule;
use crate::script::Script;
use crate::source_code::SourceCode;

/// JS::ProgramType: whether source text is a classic script or a module.
pub type JSProgramType = u8;

pub const JS_PROGRAM_TYPE_SCRIPT: JSProgramType = 0;
pub const JS_PROGRAM_TYPE_MODULE: JSProgramType = 1;

const _: () = assert!(JS_PROGRAM_TYPE_SCRIPT == ProgramType::Script as u8);
const _: () = assert!(JS_PROGRAM_TYPE_MODULE == ProgramType::Module as u8);

pub fn program_type_from_abi(program_type: JSProgramType) -> ProgramType {
    match program_type {
        JS_PROGRAM_TYPE_SCRIPT => ProgramType::Script,
        JS_PROGRAM_TYPE_MODULE => ProgramType::Module,
        program_type => panic!("{program_type} is not a program type"),
    }
}

/// A program that an embedder parsed, and compiled if it has no syntax errors, outside the VM, on any thread, to turn
/// into a record on the VM's thread later. It holds nothing of the VM or its heap, so any thread may create, inspect or
/// destroy it, and it may move between threads.
pub struct EmbedderProgram(Program);

enum Program {
    Parsed(ParsedProgram),
    Compiled(EmbedderCompiledProgram),
}

/// A program compiled to bytecode, which no VM owns yet. A clone shares everything with the original, and each can be
/// turned into a record of its own, in any realm, with the caches and functions that depend on that realm. Any thread
/// may clone, measure or destroy it.
#[derive(Clone)]
pub struct EmbedderCompiledProgram(CompiledProgram);

impl EmbedderCompiledProgram {
    /// Whether the code that the program's functions compile to stays with the program from now on, so that the next
    /// record finds them compiled. Otherwise, it goes away with the function that compiled it.
    pub fn set_retains_compiled_functions(&self, retains_compiled_functions: bool) {
        self.0.set_retains_compiled_functions(retains_compiled_functions);
    }

    /// The bytes that the program holds on to right now, which grows as functions compile while it retains them.
    pub fn memory_size(&self) -> usize {
        self.0.memory_size()
    }

    /// Keys the JIT hints of the program's functions by `partition`, which names the partition of the HTTP cache that
    /// the source was fetched in, and `content_fingerprint`, a fingerprint of the source's content, so that a program
    /// compiled later from the same content in the same partition finds them, even after this one is gone. Programs
    /// without this have no hints. Any thread may call this.
    pub fn set_jit_hint_source(&self, partition: &[u8], content_fingerprint: &[u8]) {
        self.0.set_jit_hint_source(partition, content_fingerprint);
    }
}

impl EmbedderProgram {
    /// Parses `source` as a classic script or a module, with its lines counted from `line_number_offset`, except that
    /// a module's lines start at 1 or later, and compiles it if it has no syntax errors. The bytecode covers the top
    /// level and the functions it invokes right away; every other function compiles on its first call. Any thread may
    /// call this.
    pub fn parse_and_compile(source: &ak::Utf16String, program_type: ProgramType, line_number_offset: usize) -> Self {
        let parsed = parse(source, program_type, line_number_offset);
        if parsed.has_errors() {
            return Self(Program::Parsed(parsed));
        }
        Self(Program::Compiled(EmbedderCompiledProgram(
            compile_parsed_program_off_thread(parsed),
        )))
    }

    pub fn from_compiled(compiled: EmbedderCompiledProgram) -> Self {
        Self(Program::Compiled(compiled))
    }

    /// The compiled program, if the source parsed without syntax errors.
    pub fn compiled(&self) -> Option<&EmbedderCompiledProgram> {
        match &self.0 {
            Program::Parsed(_) => None,
            Program::Compiled(compiled) => Some(compiled),
        }
    }

    /// The Script Record of a classic script from the code of `source_code`, which this compiles now if it is only
    /// parsed, and whose code reports the filename of the source code. Its dynamic imports resolve against `filename`,
    /// and `host_defined` is its [[HostDefined]]. Returns the syntax errors of a parsed program that has any instead.
    /// Only the VM's thread may call this.
    pub fn create_script(
        self,
        vm: &Vm,
        realm: Gc<Realm>,
        source_code: Rc<SourceCode>,
        filename: &str,
        host_defined: ForeignCellSlot,
    ) -> Result<Gc<Script>, Vec<ParserError>> {
        let compiled = match self.0 {
            Program::Parsed(parsed) => compile_script(parsed_program_without_errors(parsed)?),
            Program::Compiled(compiled) => compiled.0.into_script(),
        };
        Ok(Script::create(vm, realm, compiled, source_code, filename, host_defined))
    }

    /// Like create_script(), but for a module, whose imports resolve against `filename`.
    pub fn create_module(
        self,
        vm: &Vm,
        realm: Gc<Realm>,
        source_code: Rc<SourceCode>,
        filename: &str,
        host_defined: ForeignCellSlot,
    ) -> Result<Gc<SourceTextModule>, Vec<ParserError>> {
        let compiled = match self.0 {
            Program::Parsed(parsed) => compile_module(parsed_program_without_errors(parsed)?),
            Program::Compiled(compiled) => compiled.0.into_module(),
        };
        Ok(SourceTextModule::create(
            vm,
            realm,
            filename,
            compiled,
            source_code,
            host_defined,
        ))
    }
}

/// The parsed program, if it has no syntax errors, and its syntax errors otherwise.
fn parsed_program_without_errors(parsed: ParsedProgram) -> Result<ParsedProgram, Vec<ParserError>> {
    if parsed.has_errors() {
        return Err(ParserError::all_from_parsed_program(&parsed));
    }
    Ok(parsed)
}

/// Drops every JIT hint of the process (see `jit_hints`), as when the HTTP memory cache is cleared. Any thread may call
/// this.
#[unsafe(no_mangle)]
pub extern "C" fn js_jit_hints_clear() {
    crate::jit_hints::table().clear();
}
