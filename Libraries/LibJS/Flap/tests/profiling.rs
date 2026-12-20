/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use flapc::{
    Architecture, CompilationUnit, CompileOptions, Compiler, ObjectFormat, ParsedCompilationUnit, SourceInput, Target,
};

const PROGRAM: &str = "
inline fn count_check() @profiling {
    let vm = load_vm();
    or8_mem([vm, VM_EXECUTION_GENERATION], 2);
    or32_mem([vm, VM_EXECUTION_GENERATION], 0x30000);
    sub32_mem([vm, VM_EXECUTION_GENERATION], 5);
}

handler Check() {
    count_check();
    dispatch_next;
}

handler Jump(target: BytecodeOffset) @terminator = jump(target);
loop_variants(Jump) { count_check(); }
";

fn parse() -> ParsedCompilationUnit<'static> {
    CompilationUnit {
        source: SourceInput {
            name: "profiling.flap",
            contents: PROGRAM,
        },
        constants: Some(SourceInput {
            name: "layout.conf",
            contents: include_str!("interpreter-layout.conf"),
        }),
    }
    .parse()
    .unwrap()
}

fn compile(unit: &ParsedCompilationUnit<'_>, architecture: Architecture, profiling: bool) -> String {
    let compiler = Compiler::new(CompileOptions {
        target: Target {
            architecture,
            object_format: ObjectFormat::Elf,
        },
        has_jscvt: false,
        has_lzcnt: false,
        has_bmi1: false,
        has_lse: false,
        enable_assertions: true,
        profiling,
        profile: flapc::Profile::JavaScript,
    });
    let prepared = compiler.prepare_parsed(unit).unwrap();
    compiler.compile_prepared(&prepared).unwrap().as_str().to_owned()
}

/// The hot code of a handler.
fn handler<'a>(assembly: &'a str, name: &str) -> &'a str {
    let start = assembly
        .find(&format!("asm_handler_{name}:"))
        .expect("the handler is emitted");
    let end = assembly
        .find(&format!("asm_handler_{name}_hot_end:"))
        .expect("the handler ends");
    &assembly[start..end]
}

#[test]
fn compiles_profiling_code_only_into_the_profiling_variant() {
    let unit = parse();
    for architecture in [Architecture::X86_64, Architecture::Aarch64] {
        let plain = compile(&unit, architecture, false);
        assert!(plain.contains("CSYM(js_interpreter):"), "{plain}");
        assert!(!plain.contains("_profiling"), "{plain}");
        assert!(!handler(&plain, "Check").contains("56]"), "{plain}");

        let profiling = compile(&unit, architecture, true);
        assert!(profiling.contains("CSYM(js_interpreter_profiling):"), "{profiling}");
        assert!(
            profiling.contains("CSYM(js_interpreter_handler_ranges_profiling):"),
            "{profiling}"
        );
        assert!(!profiling.contains("CSYM(js_interpreter):"), "{profiling}");
        assert!(handler(&profiling, "Check").contains("56]"), "{profiling}");
        assert!(!handler(&plain, "JumpLoop").contains("56]"), "{plain}");
        assert!(!handler(&profiling, "Jump").contains("56]"), "{profiling}");
        assert!(handler(&profiling, "JumpLoop").contains("56]"), "{profiling}");
    }
}

#[test]
fn updates_memory_with_one_instruction_on_x86_64() {
    let assembly = compile(&parse(), Architecture::X86_64, true);
    let handler = handler(&assembly, "Check");
    for instruction in ["or BYTE PTR [", "or DWORD PTR [", "sub DWORD PTR ["] {
        assert_eq!(handler.matches(instruction).count(), 1, "{instruction}\n{handler}");
    }
}

#[test]
fn updates_memory_through_scratch_registers_on_aarch64() {
    let assembly = compile(&parse(), Architecture::Aarch64, true);
    let handler = handler(&assembly, "Check");
    for (instruction, count) in [
        ("ldrb w9, [x20, #56]", 1),
        ("orr w9, w9, #0x2", 1),
        ("strb w9, [x20, #56]", 1),
        ("ldr w9, [x20, #56]", 2),
        ("orr w9, w9, #0x30000", 1),
        ("sub x9, x9, #5", 1),
        ("str w9, [x20, #56]", 2),
    ] {
        assert_eq!(handler.matches(instruction).count(), count, "{instruction}\n{handler}");
    }
}
