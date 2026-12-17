/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use flapc::{Architecture, CompilationUnit, CompileOptions, Compiler, ObjectFormat, SourceInput, Target};

const PROGRAM: &str = "
handler Check() {
    let vm = load_vm();
    let offset: u64 = vm.heap_region_base;
    let masked = and_cage_offset_mask(offset);
    or8_mem([masked, 0], 1);
    dispatch_next;
}
";

fn javascript_compiler(architecture: Architecture, object_format: ObjectFormat, profiling: bool) -> Compiler {
    Compiler::new(CompileOptions {
        target: Target {
            architecture,
            object_format,
        },
        has_jscvt: false,
        has_lzcnt: false,
        has_bmi1: false,
        has_lse: false,
        enable_assertions: true,
        profiling,
        profile: flapc::Profile::JavaScript,
    })
}

fn unit() -> CompilationUnit<'static> {
    CompilationUnit {
        source: SourceInput {
            name: "cage_offset_mask.flap",
            contents: PROGRAM,
        },
        constants: Some(SourceInput {
            name: "layout.conf",
            contents: include_str!("interpreter-layout.conf"),
        }),
    }
}

fn compile(architecture: Architecture, object_format: ObjectFormat, profiling: bool) -> String {
    javascript_compiler(architecture, object_format, profiling)
        .compile(unit())
        .unwrap()
        .as_str()
        .to_owned()
}

/// The hot code of the Check handler.
fn check_handler(assembly: &str) -> &str {
    let start = assembly.find("asm_handler_Check:").expect("the handler is emitted");
    let end = assembly.find("asm_handler_Check_hot_end:").expect("the handler ends");
    &assembly[start..end]
}

#[test]
fn defines_a_cage_offset_mask_word_for_each_variant() {
    for architecture in [Architecture::X86_64, Architecture::Aarch64] {
        for (profiling, symbol) in [
            (false, "js_interpreter_cage_offset_mask"),
            (true, "js_interpreter_cage_offset_mask_profiling"),
        ] {
            let assembly = compile(architecture, ObjectFormat::Elf, profiling);
            let definition = format!(".globl CSYM({symbol})\nCSYM({symbol}):\nasm_cage_offset_mask:\n    .quad 0\n");
            assert!(assembly.contains(&definition), "{assembly}");
        }
    }
}

#[test]
fn masks_with_one_instruction_on_x86_64() {
    let assembly = compile(Architecture::X86_64, ObjectFormat::Elf, false);
    let handler = check_handler(&assembly);
    assert_eq!(
        handler.matches(", QWORD PTR [rip + asm_cage_offset_mask]").count(),
        1,
        "{handler}"
    );
    assert!(handler.contains("    and "), "{handler}");
}

#[test]
fn masks_through_a_scratch_register_on_aarch64() {
    for (object_format, page, page_offset) in [
        (
            ObjectFormat::Elf,
            "adrp x9, asm_cage_offset_mask\n",
            "ldr x9, [x9, :lo12:asm_cage_offset_mask]",
        ),
        (
            ObjectFormat::MachO,
            "adrp x9, asm_cage_offset_mask@PAGE\n",
            "ldr x9, [x9, asm_cage_offset_mask@PAGEOFF]",
        ),
    ] {
        let assembly = compile(Architecture::Aarch64, object_format, false);
        let handler = check_handler(&assembly);
        for instruction in [page, page_offset, ", x9\n"] {
            assert_eq!(handler.matches(instruction).count(), 1, "{instruction}\n{handler}");
        }
    }
}

fn webassembly_compiler() -> Compiler {
    Compiler::new(CompileOptions {
        target: Target {
            architecture: Architecture::X86_64,
            object_format: ObjectFormat::Elf,
        },
        has_jscvt: false,
        has_lzcnt: false,
        has_bmi1: false,
        has_lse: false,
        enable_assertions: true,
        profiling: false,
        profile: flapc::Profile::WebAssembly,
    })
}

#[test]
fn is_rejected_in_a_program_prepared_for_another_profile() {
    let prepared = javascript_compiler(Architecture::X86_64, ObjectFormat::Elf, false)
        .prepare(unit())
        .unwrap();
    let error = webassembly_compiler()
        .compile_prepared(&prepared)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("and_cage_offset_mask is not available in the WebAssembly profile"),
        "{error}"
    );
}

#[test]
fn is_rejected_in_the_webassembly_profile() {
    let source = "
handler Check() @opcode(0x01) {
    let stack: Sequence<u64> = alias(vsp);
    stack[0] = and_cage_offset_mask(stack[0]);
    dispatch_next;
}

handler Fallback() @fallback {
    exit;
}
";
    let error = webassembly_compiler()
        .compile(CompilationUnit {
            source: SourceInput {
                name: "wasm.flap",
                contents: source,
            },
            constants: None,
        })
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("and_cage_offset_mask is not available in the WebAssembly profile"),
        "{error}"
    );
}
