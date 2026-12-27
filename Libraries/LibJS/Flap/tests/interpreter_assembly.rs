/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use flapc::{Architecture, CompilationUnit, CompileOptions, Compiler, ObjectFormat, SourceInput, Target};
use std::fs;
use std::path::{Path, PathBuf};

const INTERPRETER: &str = include_str!("../../Interpreter/interpreter.flap");
const LAYOUT: &str = include_str!("interpreter-layout.conf");

fn compile_interpreter(architecture: Architecture) -> String {
    compile_interpreter_for(Target {
        architecture,
        object_format: ObjectFormat::Elf,
    })
}

fn compile_interpreter_for(target: Target) -> String {
    let compiler = Compiler::new(CompileOptions {
        target,
        has_jscvt: false,
        has_lzcnt: false,
        has_bmi1: false,
        has_lse: false,
        enable_assertions: true,
        profiling: false,
        profile: flapc::Profile::JavaScript,
    });
    compiler
        .compile(CompilationUnit {
            source: SourceInput {
                name: "interpreter.flap",
                contents: INTERPRETER,
            },
            constants: Some(SourceInput {
                name: "interpreter-layout.conf",
                contents: LAYOUT,
            }),
        })
        .expect("interpreter compilation should succeed")
        .as_str()
        .to_owned()
}

fn snapshot_path(file_name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("interpreter-assembly")
        .join(file_name)
}

fn compare_or_rebaseline(file_name: &str, assembly: &str) {
    let path = snapshot_path(file_name);
    if std::env::var_os("FLAP_REBASELINE").is_some() {
        fs::write(&path, assembly).unwrap_or_else(|error| panic!("failed to write {}: {error}", path.display()));
        return;
    }

    let expected =
        fs::read_to_string(&path).unwrap_or_else(|error| panic!("failed to read {}: {error}", path.display()));
    assert!(
        assembly == expected,
        "{} is out of date; rebaseline with FLAP_REBASELINE=1 cargo test --test interpreter_assembly",
        path.display()
    );
}

#[test]
fn interpreter_assembly_matches_snapshots() {
    compare_or_rebaseline("x86_64.S", &compile_interpreter(Architecture::X86_64));
    compare_or_rebaseline("aarch64.S", &compile_interpreter(Architecture::Aarch64));
}

/// Handlers move the stack pointer around their calls, so a stack walk can only find the frame through rbp.
#[test]
fn describes_the_windows_frame_by_its_frame_register() {
    let assembly = compile_interpreter_for(Target {
        architecture: Architecture::X86_64,
        object_format: ObjectFormat::Coff,
    });
    let prologue_start = assembly.find("    .seh_pushreg rbp\n").unwrap();
    let prologue_end = assembly.find("    .seh_endprologue\n").unwrap();
    let prologue = &assembly[prologue_start..prologue_end];
    assert_eq!(prologue.matches("    push ").count(), 7, "{prologue}");
    assert!(prologue.contains("    sub rsp, 56\n"), "{prologue}");
    // NB: Seven saved registers of 8 bytes each, and the 56 bytes below them.
    assert!(prologue.ends_with("    .seh_setframe rbp, 112\n"), "{prologue}");
}

#[test]
fn makes_the_labels_inside_the_interpreter_alternate_entries_in_mach_o() {
    for architecture in [Architecture::Aarch64, Architecture::X86_64] {
        let assembly = compile_interpreter_for(Target {
            architecture,
            object_format: ObjectFormat::MachO,
        });
        let (_, procedure) = assembly.split_once(".cfi_startproc\n").unwrap();
        let (procedure, after_procedure) = procedure.split_once(".cfi_endproc\n").unwrap();
        let lines: Vec<&str> = procedure.lines().collect();
        let mut labels = Vec::new();
        for (index, line) in lines.iter().enumerate() {
            // A label that is a number has no symbol.
            if let Some(label) = line.strip_suffix(':')
                && !label.starts_with(|first: char| first.is_ascii_digit())
            {
                assert_eq!(lines[index - 1], format!(".alt_entry {label}"));
                labels.push(label);
            }
        }
        for label in [
            "asm_handler_fallback",
            "asm_handler_Mov",
            "asm_cold_handler_paths",
            "asm_assertion_failure_traps",
            ".Lexit",
        ] {
            assert!(labels.contains(&label), "{label}");
        }
        assert!(!after_procedure.contains(".alt_entry"), "{after_procedure}");
        assert!(assembly.ends_with(".subsections_via_symbols\n"), "{after_procedure}");
    }
}

/// The interpreter's code from its exit to its end.
fn exit(assembly: &str) -> &str {
    let (_, exit) = assembly.split_once(".Lexit:\n").unwrap();
    let (exit, _) = exit.split_once(".cfi_endproc\n").unwrap();
    exit
}

#[test]
fn has_the_unwind_rules_for_the_exit_in_mach_o_that_it_has_in_elf() {
    for (architecture, last_rule) in [
        (Architecture::Aarch64, "    .cfi_def_cfa sp, 0\n    ret\n"),
        (Architecture::X86_64, "    .cfi_def_cfa rsp, 8\n    ret\n"),
    ] {
        let exit_in = |object_format| {
            let assembly = compile_interpreter_for(Target {
                architecture,
                object_format,
            });
            exit(&assembly).to_owned()
        };
        let elf = exit_in(ObjectFormat::Elf);
        assert!(elf.contains(last_rule), "{elf}");
        assert_eq!(exit_in(ObjectFormat::MachO), elf);
    }
}

#[test]
fn keeps_helper_setup_out_of_the_hot_handler_region() {
    for architecture in [Architecture::X86_64, Architecture::Aarch64] {
        let assembly = compile_interpreter(architecture);
        let cold_start = assembly.find("asm_cold_handler_paths:").unwrap();
        for handler in ["Exp", "ExpRhsInt32"] {
            assert!(assembly.find(&format!("asm_handler_{handler}:")).unwrap() > cold_start);
        }
    }
}

#[test]
fn copies_helper_arguments_only_on_windows() {
    const CALL: &str = "    call CSYM(asm_try_get_by_id_cache)";
    const COPIES: &str = "    mov rcx, rdi\n    mov rdx, rsi\n";
    for (object_format, copies) in [
        (ObjectFormat::Elf, false),
        (ObjectFormat::MachO, false),
        (ObjectFormat::Coff, true),
    ] {
        let assembly = compile_interpreter_for(Target {
            architecture: Architecture::X86_64,
            object_format,
        });
        assert!(assembly.contains(CALL));
        assert_eq!(assembly.contains(&format!("{COPIES}{CALL}")), copies);
    }
}

#[test]
fn keeps_assertion_traps_after_all_hot_and_cold_handlers() {
    for (architecture, trap) in [(Architecture::X86_64, "    ud2"), (Architecture::Aarch64, "    brk")] {
        let assembly = compile_interpreter(architecture);
        let (hot, cold) = assembly.split_once("asm_cold_handler_paths:").unwrap();
        assert!(!hot.contains(trap));
        let (cold, traps) = cold.split_once("asm_assertion_failure_traps:").unwrap();
        assert!(!cold.contains(trap));
        assert!(traps.contains(trap));
        assert!(!traps.contains("asm_handler_"));
        assert!(hot.contains("assert_failure"));
        assert!(!assembly.contains("assert_ok"));
    }
}
