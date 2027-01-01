/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Generates Rust bytecode instruction types from Flap.
//!
//! The generated code lives in $OUT_DIR/instruction_generated.rs and is
//! included! from src/bytecode/instruction.rs.

use flapc::metadata::Field;
use flapc::metadata::InstructionDefinition;
use flapc::rust_bytecode::GeneratorResult;
use flapc::rust_bytecode::InstructionSet;
use flapc::rust_bytecode::count_field_name;
use flapc::rust_bytecode::generate_field_reads;
use flapc::rust_bytecode::generate_instruction_falls_through_from_opcode;
use flapc::rust_bytecode::generate_instruction_is_terminator_from_opcode;
use flapc::rust_bytecode::generate_instruction_length_from_bytes;
use flapc::rust_bytecode::generate_instruction_name_from_opcode;
use flapc::rust_bytecode::generate_num_opcodes_const;
use flapc::rust_bytecode::generate_opcode_enum;
use flapc::rust_bytecode::generate_typed_instructions;
use flapc::rust_bytecode::rust_field_name;
use flapc::rust_bytecode::scaled;
use std::fs;
use std::io::Write;
use std::path::Path;

/// Path prefix of the `read_u32` / `read_u64` helpers used by generated field reads.
const READER: &str = "super::operand::";

fn generate_rust_code(mut w: impl Write, instruction_set: &InstructionSet) -> Result<(), Box<dyn std::error::Error>> {
    let ops = &instruction_set.ops;
    writeln!(w, "// @generated from Libraries/LibJS/Interpreter/interpreter.flap")?;
    writeln!(w, "// Do not edit manually.")?;
    writeln!(w)?;
    writeln!(w, "use super::operand::*;")?;
    writeln!(w)?;

    generate_opcode_enum(&mut w, ops)?;
    generate_num_opcodes_const(&mut w, ops)?;
    generate_instruction_length_from_bytes(&mut w, ops, "super::operand::InstructionLengthError")?;
    generate_instruction_name_from_opcode(&mut w, ops)?;
    generate_instruction_dump_from_bytes(&mut w, ops)?;
    generate_visit_labels_from_bytes(&mut w, ops)?;
    generate_visit_operands_from_bytes(&mut w, ops)?;
    generate_instruction_is_terminator_from_opcode(&mut w, ops)?;
    generate_instruction_falls_through_from_opcode(&mut w, ops)?;
    generate_typed_instructions(
        &mut w,
        ops,
        "typed",
        "crate::bytecode::codegen::emitter::BlockEncoder<'_>",
        |w, op| generate_specializations(w, op, instruction_set),
    )?;

    Ok(())
}

/// Try the most specific forms first, falling back to the ordinary encoding.
fn generate_specializations(
    mut w: impl Write,
    op: &InstructionDefinition,
    instruction_set: &InstructionSet,
) -> GeneratorResult {
    let mut emit = |form: &InstructionDefinition, condition: &str, constants: &[String]| -> GeneratorResult {
        let values = form
            .typed_fields()
            .map(|field| rust_field_name(&field.name))
            .map(|name| {
                if constants.contains(&name) {
                    name
                } else {
                    format!("{name}: self.{name}")
                }
            })
            .collect::<Vec<_>>();
        writeln!(w, "        if {condition} {{")?;
        writeln!(
            w,
            "            return {} {{ {} }}.encode(encoder);",
            form.name,
            values.join(", ")
        )?;
        writeln!(w, "        }}")?;
        Ok(())
    };
    // A loop variant gets its own operand specializations, just like the ordinary jump.
    if let Some(variant) = instruction_set
        .base_ops()
        .iter()
        .find(|variant| variant.loop_variant_of.as_ref() == Some(&op.name))
    {
        emit(variant, "encoder.is_back_edge", &[])?;
    }
    let mut forms = instruction_set
        .specializations()
        .filter(|(specialization, _)| specialization.bytecode == op.name)
        .collect::<Vec<_>>();
    forms.sort_by_key(|(specialization, _)| std::cmp::Reverse(specialization.parameters.len()));
    for (specialization, specialized) in forms {
        let conditions = specialization
            .parameters
            .iter()
            .map(|name| format!("let Some({name}) = encoder.constants.get_int32(self.{name})"))
            .collect::<Vec<_>>();
        emit(specialized, &conditions.join(" && "), &specialization.parameters)?;
    }
    Ok(())
}

fn generate_instruction_dump_from_bytes(
    mut w: impl Write,
    ops: &[InstructionDefinition],
) -> Result<(), Box<dyn std::error::Error>> {
    writeln!(w, "#[cfg(not(test))]")?;
    writeln!(w, "#[allow(unused_variables)]")?;
    writeln!(
        w,
        "pub fn dump_instruction_from_bytes(opcode: u8, bytes: &[u8], at: usize, dumper: &mut super::dump::BytecodeDumper<'_>) {{"
    )?;
    writeln!(w, "    match opcode {{")?;

    for (i, op) in ops.iter().enumerate() {
        writeln!(w, "        {i} => {{")?;
        generate_field_reads(&mut w, op, READER)?;
        writeln!(w, "            dumper.begin_instruction(\"{}\");", op.name)?;

        for (index, f) in op.fields.iter().enumerate() {
            let ty = f.ty.trim();
            if (f.name == "m_cache" && ty != "EnvironmentCoordinate")
                || op.array.as_ref().is_some_and(|array| array.count_field_index == index)
            {
                continue;
            }

            let rname = rust_field_name(&f.name);
            if f.is_array {
                let array = op.array.as_ref().expect("Flap validates the trailing array");
                let count = rust_field_name(&op.fields[array.count_field_index].name);
                let offset = f.offset;
                let printer = match ty {
                    "Operand" => "append_operand_list",
                    "Optional<Operand>" => "append_optional_operand_list",
                    "Value" => "append_value_list",
                    _ => continue,
                };
                writeln!(w, "            if {count} != 0 {{")?;
                writeln!(
                    w,
                    "                dumper.append_piece(|dumper| dumper.{printer}(\"{rname}\", bytes, at + {offset}, {count} as usize));"
                )?;
                writeln!(w, "            }}")?;
                continue;
            }

            if ty == "EnvironmentCoordinate" || rname == "import_index" {
                writeln!(
                    w,
                    "            dumper.append_piece(|dumper| dumper.append_binding_name_quoted());"
                )?;
            }
            match ty {
                "Operand" => writeln!(
                    w,
                    "            dumper.append_piece(|dumper| dumper.append_operand(\"{rname}\", {rname}));"
                )?,
                "Optional<Operand>" => {
                    writeln!(w, "            if let Some({rname}) = {rname} {{")?;
                    writeln!(
                        w,
                        "                dumper.append_piece(|dumper| dumper.append_operand(\"{rname}\", {rname}));"
                    )?;
                    writeln!(w, "            }}")?;
                }
                "Label" => writeln!(
                    w,
                    "            dumper.append_piece(|dumper| dumper.append_label(\"{rname}\", {rname}.0));"
                )?,
                "PropertyKeyTableIndex" => {
                    writeln!(
                        w,
                        "            dumper.append_piece(|dumper| dumper.append_property_key_quoted({rname}.0));"
                    )?;
                }
                "IdentifierTableIndex" => {
                    writeln!(
                        w,
                        "            dumper.append_piece(|dumper| dumper.append_identifier_quoted({rname}.0));"
                    )?;
                }
                "Optional<IdentifierTableIndex>" => {
                    writeln!(w, "            if let Some({rname}) = {rname} {{")?;
                    writeln!(w, "                dumper.append(\" \\u{{1b}}[37;1m(\");")?;
                    writeln!(w, "                dumper.append_identifier_plain({rname}.0);")?;
                    writeln!(w, "                dumper.append(\")\\u{{1b}}[0m\");")?;
                    writeln!(w, "            }}")?;
                }
                "TemplateObjectCacheIndex" => writeln!(
                    w,
                    "            dumper.append_piece(|dumper| dumper.append_template_strings({rname}));"
                )?,
                "StringTableIndex" => writeln!(
                    w,
                    "            dumper.append_piece(|dumper| dumper.append_string({rname}.0));"
                )?,
                "Optional<StringTableIndex>" => {
                    writeln!(w, "            if let Some({rname}) = {rname} {{")?;
                    writeln!(
                        w,
                        "                dumper.append_piece(|dumper| dumper.append_string({rname}.0));"
                    )?;
                    writeln!(w, "            }}")?;
                }
                "bool" => writeln!(
                    w,
                    "            dumper.append_piece(|dumper| dumper.append_bool(\"{rname}\", {rname}));"
                )?,
                "PutKind" => writeln!(
                    w,
                    "            dumper.append_piece(|dumper| dumper.append_put_kind(\"{rname}\", {rname}));"
                )?,
                "ArgumentsKind" => writeln!(
                    w,
                    "            dumper.append_piece(|dumper| dumper.append_arguments_kind(\"{rname}\", {rname}));"
                )?,
                "GetIteratorMode" => writeln!(
                    w,
                    "            dumper.append_piece(|dumper| dumper.append_get_iterator_mode(\"{rname}\", {rname}));"
                )?,
                "ArithFeedbackIndex"
                | "ValueFeedbackIndex"
                | "CallFeedbackIndex"
                | "KeyedFeedbackIndex"
                | "PropertyLookupCacheIndex"
                | "ProfiledPropertyLookupCacheIndex"
                | "GlobalVariableCacheIndex"
                | "EnvironmentCoordinateCacheIndex"
                | "ObjectShapeCacheIndex" => writeln!(
                    w,
                    "            dumper.append_piece(|dumper| dumper.append_number(\"{rname}\", {rname}));"
                )?,
                _ if rname == "shared_function_data_index" => {
                    writeln!(
                        w,
                        "            dumper.append_piece(|dumper| dumper.append_number(\"{rname}\", {rname}));"
                    )?;
                    writeln!(w, "            dumper.append_function_name({rname});")?;
                }
                "i32" | "u32" | "u64" | "u8" | "u16" => writeln!(
                    w,
                    "            dumper.append_piece(|dumper| dumper.append_number(\"{rname}\", {rname}));"
                )?,
                _ => {}
            }
        }

        writeln!(w, "        }}")?;
    }

    writeln!(w, "        _ => unreachable!(\"unknown bytecode opcode\"),")?;
    writeln!(w, "    }}")?;
    writeln!(w, "}}")?;
    writeln!(w)?;
    Ok(())
}

/// Emit the function that finds every operand of the instruction at an offset, for the code that rewrites what
/// has been assembled. It calls the visitor with the offset of the operand and whether the instruction reads it,
/// writes it, and may leave it out.
fn generate_visit_operands_from_bytes(
    mut w: impl Write,
    ops: &[InstructionDefinition],
) -> Result<(), Box<dyn std::error::Error>> {
    writeln!(w, "#[allow(unused_variables)]")?;
    writeln!(
        w,
        "pub fn visit_operands_from_bytes(opcode: u8, bytes: &[u8], at: usize, visitor: &mut dyn FnMut(usize, bool, bool, bool)) {{"
    )?;
    writeln!(w, "    match opcode {{")?;
    for (i, op) in ops.iter().enumerate() {
        let operand_fields: Vec<&Field> = op
            .fields
            .iter()
            .filter(|f| f.ty == "Operand" || f.ty == "Optional<Operand>")
            .collect();
        if operand_fields.is_empty() {
            continue;
        }
        writeln!(w, "        {i} => {{")?;
        generate_field_reads(&mut w, op, READER)?;
        for f in operand_fields {
            let offset = f.offset;
            let reads = f.mode != flapc::metadata::ParameterMode::Out;
            let writes = f.mode != flapc::metadata::ParameterMode::In;
            let optional = f.ty != "Operand";
            if f.is_array {
                let count = rust_field_name(count_field_name(op, f));
                let element_size = op.array.as_ref().expect("array metadata").element_size;
                writeln!(w, "            for index in 0..{count} as usize {{")?;
                let element_offset = scaled("index", element_size);
                writeln!(
                    w,
                    "                visitor(at + {offset} + {element_offset}, {reads}, {writes}, {optional});"
                )?;
                writeln!(w, "            }}")?;
            } else {
                writeln!(w, "            visitor(at + {offset}, {reads}, {writes}, {optional});")?;
            }
        }
        writeln!(w, "        }}")?;
    }
    writeln!(w, "        _ => {{}}")?;
    writeln!(w, "    }}")?;
    writeln!(w, "}}")?;
    writeln!(w)?;
    Ok(())
}

fn generate_visit_labels_from_bytes(
    mut w: impl Write,
    ops: &[InstructionDefinition],
) -> Result<(), Box<dyn std::error::Error>> {
    writeln!(w, "#[allow(unused_variables)]")?;
    writeln!(
        w,
        "pub fn visit_labels_from_bytes(opcode: u8, bytes: &[u8], at: usize, visitor: &mut dyn FnMut(u32)) {{"
    )?;
    writeln!(w, "    match opcode {{")?;

    for (i, op) in ops.iter().enumerate() {
        let label_fields: Vec<&Field> = op.fields.iter().filter(|f| f.ty == "Label").collect();
        if label_fields.is_empty() {
            continue;
        }
        writeln!(w, "        {i} => {{")?;
        generate_field_reads(&mut w, op, READER)?;
        for f in label_fields {
            let rname = rust_field_name(&f.name);
            writeln!(w, "            visitor({rname}.0);")?;
        }
        writeln!(w, "        }}")?;
    }

    writeln!(w, "        _ => {{}}")?;
    writeln!(w, "    }}")?;
    writeln!(w, "}}")?;
    writeln!(w)?;
    Ok(())
}

pub fn generate(instruction_set: &InstructionSet, out_dir: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true) // empties contents of the file
        .open(out_dir.join("instruction_generated.rs"))?;
    generate_rust_code(file, instruction_set)
}
