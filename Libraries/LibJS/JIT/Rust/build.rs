/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Build script that generates the JIT's bytecode decoder from Flap.
//!
//! The generated code lives in $OUT_DIR/decoder_generated.rs and is
//! included! from src/bytecode/instruction.rs. The instruction set loading,
//! the `Instruction` enum and the field readers are shared with
//! `Libraries/LibJS/Rust/build.rs` through `flapc::rust_bytecode`.

use flapc::metadata::Field;
use flapc::metadata::InstructionDefinition;
use flapc::metadata::ParameterMode;
use flapc::metadata::SlowPathAbi as FlapSlowPathAbi;
use flapc::metadata::SlowPathLayout;
use flapc::metadata::field_type_info;
use flapc::rust_bytecode::InstructionSet;
use flapc::rust_bytecode::count_field_name;
use flapc::rust_bytecode::generate_encode_method;
use flapc::rust_bytecode::generate_field_reads;
use flapc::rust_bytecode::generate_instruction_enum;
use flapc::rust_bytecode::generate_instruction_length_from_bytes;
use flapc::rust_bytecode::generate_num_opcodes_const;
use flapc::rust_bytecode::generate_opcode_enum;
use flapc::rust_bytecode::generate_opcode_method;
use flapc::rust_bytecode::read_expr_for_type;
use flapc::rust_bytecode::rust_field_name;
use flapc::rust_bytecode::scaled;
use flapc::rust_bytecode::wildcard_pattern;
use std::env;
use std::error::Error;
use std::fs;
use std::io::BufWriter;
use std::io::Write;
use std::path::PathBuf;

type GeneratorResult = Result<(), Box<dyn Error>>;

/// The generated code is included into a module that defines `read_u32` and `read_u64`.
const READER: &str = "";

fn is_operand_type(ty: &str) -> bool {
    ty == "Operand" || ty == "Optional<Operand>"
}

/// Binds the fields selected by `bind` by name and ignores the others.
fn binding_pattern(op: &InstructionDefinition, bind: impl Fn(&Field) -> bool) -> String {
    let fields = &op.fields;
    if !fields.iter().any(&bind) {
        return wildcard_pattern(op);
    }
    let bindings = fields
        .iter()
        .map(|field| {
            let name = rust_field_name(&field.name);
            if bind(field) { name } else { format!("{name}: _") }
        })
        .collect::<Vec<_>>();
    format!("Instruction::{} {{ {} }}", op.name, bindings.join(", "))
}

fn generate_opcode_impl(mut w: impl Write, ops: &[InstructionDefinition]) -> GeneratorResult {
    writeln!(w, "impl OpCode {{")?;
    writeln!(w, "    /// The opcode with the given type byte, if there is one.")?;
    writeln!(w, "    pub fn from_u8(value: u8) -> Option<OpCode> {{")?;
    writeln!(w, "        match value {{")?;
    for (i, op) in ops.iter().enumerate() {
        writeln!(w, "            {i} => Some(OpCode::{}),", op.name)?;
    }
    writeln!(w, "            _ => None,")?;
    writeln!(w, "        }}")?;
    writeln!(w, "    }}")?;
    writeln!(w)?;
    writeln!(w, "    /// Whether instructions with this opcode end a basic block.")?;
    writeln!(w, "    pub fn is_terminator(self) -> bool {{")?;
    let terminators = ops
        .iter()
        .filter(|op| op.is_terminator)
        .map(|op| format!("OpCode::{}", op.name))
        .collect::<Vec<_>>();
    writeln!(w, "        matches!(self, {})", terminators.join(" | "))?;
    writeln!(w, "    }}")?;
    writeln!(w)?;
    writeln!(
        w,
        "    /// Whether control can continue with the next instruction: true for every"
    )?;
    writeln!(
        w,
        "    /// non-terminator and for terminators like `JumpTrue` that only sometimes jump."
    )?;
    writeln!(w, "    pub fn can_fall_through(self) -> bool {{")?;
    let enders = ops
        .iter()
        .filter(|op| !op.can_fall_through())
        .map(|op| format!("OpCode::{}", op.name))
        .collect::<Vec<_>>();
    writeln!(w, "        !matches!(self, {})", enders.join(" | "))?;
    writeln!(w, "    }}")?;
    writeln!(w)?;
    writeln!(
        w,
        "    /// This instruction counts a loop iteration in the interpreter."
    )?;
    writeln!(w, "    pub fn is_loop_back_edge(self) -> bool {{")?;
    let back_edges = ops
        .iter()
        .filter(|op| op.loop_variant_of.is_some())
        .map(|op| format!("OpCode::{}", op.name))
        .collect::<Vec<_>>();
    writeln!(w, "        matches!(self, {})", back_edges.join(" | "))?;
    writeln!(w, "    }}")?;
    writeln!(w)?;
    writeln!(w, "    pub fn name(self) -> &'static str {{")?;
    writeln!(w, "        match self {{")?;
    for op in ops {
        writeln!(w, "            OpCode::{0} => \"{0}\",", op.name)?;
    }
    writeln!(w, "        }}")?;
    writeln!(w, "    }}")?;
    writeln!(w, "}}")?;
    writeln!(w)?;
    Ok(())
}

fn generate_decode_function(mut w: impl Write, ops: &[InstructionDefinition]) -> GeneratorResult {
    writeln!(
        w,
        "/// Decodes the fields of the instruction with `opcode` at `bytes[at..at + length]`."
    )?;
    writeln!(
        w,
        "/// The caller has checked that the whole instruction lies within `bytes`. The arrays of the instruction are in `zone`."
    )?;
    writeln!(w, "#[allow(unused_variables)]")?;
    writeln!(
        w,
        "fn decode_fields<'a>(opcode: u8, bytes: &[u8], at: usize, length: usize, zone: &'a Zone) -> Result<Instruction<'a>, DecodeErrorKind> {{"
    )?;
    writeln!(w, "    match opcode {{")?;
    for (i, op) in ops.iter().enumerate() {
        let fields = &op.fields;
        writeln!(w, "        {i} => {{ // {}", op.name)?;
        generate_field_reads(&mut w, op, READER)?;
        for field in fields.iter().filter(|field| field.is_array) {
            let name = rust_field_name(&field.name);
            let count_name = rust_field_name(count_field_name(op, field));
            let offset = field.offset;
            let element_size = field_type_info(&field.ty).size;
            writeln!(w, "            let {name}_len = {count_name} as usize;")?;
            writeln!(
                w,
                "            let {name}_end = {name}_len.checked_mul({element_size}).and_then(|size| size.checked_add({offset})).ok_or(DecodeErrorKind::InvalidLength)?;"
            )?;
            writeln!(w, "            if {name}_end > length {{")?;
            writeln!(w, "                return Err(DecodeErrorKind::InvalidLength);")?;
            writeln!(w, "            }}")?;
            let element = read_expr_for_type(
                &field.ty,
                &format!("at + {offset} + {}", scaled("index", element_size)),
                READER,
            );
            writeln!(
                w,
                "            let {name} = &*zone.alloc_slice_from_iter((0..{name}_len).map(|index| {element}));"
            )?;
        }
        if fields.is_empty() {
            writeln!(w, "            Ok(Instruction::{})", op.name)?;
        } else {
            let names = fields
                .iter()
                .map(|field| rust_field_name(&field.name))
                .collect::<Vec<_>>();
            writeln!(w, "            Ok(Instruction::{} {{ {} }})", op.name, names.join(", "))?;
        }
        writeln!(w, "        }}")?;
    }
    writeln!(w, "        _ => Err(DecodeErrorKind::UnknownOpcode),")?;
    writeln!(w, "    }}")?;
    writeln!(w, "}}")?;
    writeln!(w)?;
    Ok(())
}

fn operand_role(mode: ParameterMode) -> &'static str {
    match mode {
        ParameterMode::In => "OperandRole::In",
        ParameterMode::Out => "OperandRole::Out",
        ParameterMode::InOut => "OperandRole::InOut",
    }
}

fn generate_for_each_operand_method(mut w: impl Write, ops: &[InstructionDefinition]) -> GeneratorResult {
    writeln!(
        w,
        "    /// Calls `visitor` with every operand of this instruction (skipping absent"
    )?;
    writeln!(
        w,
        "    /// optional operands) and whether the instruction reads it, writes it, or both."
    )?;
    writeln!(
        w,
        "    /// Operands are visited in field order, trailing array elements last."
    )?;
    writeln!(
        w,
        "    pub fn for_each_operand(&self, mut visitor: impl FnMut(Operand, OperandRole)) {{"
    )?;
    writeln!(w, "        match self {{")?;
    for op in ops {
        let pattern = binding_pattern(op, |field| is_operand_type(&field.ty));
        let operand_fields = op
            .fields
            .iter()
            .filter(|field| is_operand_type(&field.ty))
            .collect::<Vec<_>>();
        if operand_fields.is_empty() {
            writeln!(w, "            {pattern} => {{}}")?;
            continue;
        }
        writeln!(w, "            {pattern} => {{")?;
        for field in operand_fields {
            let name = rust_field_name(&field.name);
            let role = operand_role(field.mode);
            match (field.is_array, field.ty == "Optional<Operand>") {
                (true, true) => writeln!(
                    w,
                    "                for operand in {name}.iter().flatten() {{ visitor(*operand, {role}); }}"
                )?,
                (true, false) => writeln!(
                    w,
                    "                for operand in *{name} {{ visitor(*operand, {role}); }}"
                )?,
                (false, true) => writeln!(
                    w,
                    "                if let Some(operand) = {name} {{ visitor(*operand, {role}); }}"
                )?,
                (false, false) => writeln!(w, "                visitor(*{name}, {role});")?,
            }
        }
        writeln!(w, "            }}")?;
    }
    writeln!(w, "        }}")?;
    writeln!(w, "    }}")?;
    writeln!(w)?;
    Ok(())
}

fn generate_for_each_jump_target_method(mut w: impl Write, ops: &[InstructionDefinition]) -> GeneratorResult {
    writeln!(
        w,
        "    /// Calls `visitor` with every bytecode offset this instruction can transfer"
    )?;
    writeln!(
        w,
        "    /// control to, including the continuation of a suspending generator."
    )?;
    writeln!(
        w,
        "    pub fn for_each_jump_target(&self, mut visitor: impl FnMut(Label)) {{"
    )?;
    writeln!(w, "        match self {{")?;
    for op in ops {
        let pattern = binding_pattern(op, |field| field.ty == "Label");
        let label_fields = op.fields.iter().filter(|field| field.ty == "Label").collect::<Vec<_>>();
        if label_fields.is_empty() {
            writeln!(w, "            {pattern} => {{}}")?;
            continue;
        }
        writeln!(w, "            {pattern} => {{")?;
        for field in label_fields {
            let name = rust_field_name(&field.name);
            if field.is_array {
                writeln!(w, "                for label in *{name} {{ visitor(*label); }}")?;
            } else {
                writeln!(w, "                visitor(*{name});")?;
            }
        }
        writeln!(w, "            }}")?;
    }
    writeln!(w, "        }}")?;
    writeln!(w, "    }}")?;
    writeln!(w)?;
    Ok(())
}

/// `record_form_only` is set for targets whose interpreter passes every slow path a record, which is what Windows
/// does.
fn generate_slow_path_layout_function(
    mut w: impl Write,
    ops: &[InstructionDefinition],
    record_form_only: bool,
) -> GeneratorResult {
    writeln!(
        w,
        "/// How the slow path of `opcode` receives its operands, if it is a `SlowPathCall::Record`."
    )?;
    writeln!(w, "pub fn slow_path_layout(opcode: OpCode) -> SlowPathLayout {{")?;
    writeln!(w, "    match opcode {{")?;
    for op in ops {
        let layout = SlowPathLayout::new(op);
        let abi = match layout.abi(record_form_only) {
            FlapSlowPathAbi::Scalar => "SlowPathAbi::Scalar",
            FlapSlowPathAbi::Mixed => "SlowPathAbi::ScalarInputs",
            FlapSlowPathAbi::Record => "SlowPathAbi::Record",
        };
        let fields = layout
            .fields
            .iter()
            .map(|field| {
                format!(
                    "SlowPathField {{ instruction_offset: {}, role: {} }}",
                    field.instruction_offset,
                    operand_role(field.mode)
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        let array = match layout.array {
            Some(array) => format!(
                "Some(SlowPathArray {{ instruction_offset: {}, count_offset: {} }})",
                array.instruction_offset, array.count_offset
            ),
            None => "None".to_string(),
        };
        writeln!(
            w,
            "        OpCode::{} => SlowPathLayout {{ abi: {abi}, fields: &[{fields}], array: {array} }},",
            op.name
        )?;
    }
    writeln!(w, "    }}")?;
    writeln!(w, "}}")?;
    writeln!(w)?;
    Ok(())
}

/// Whether the slow path takes `lhs` and `rhs`, which In and InstanceOf instead pass in their record.
fn takes_values(op: &InstructionDefinition) -> bool {
    op.fields.iter().any(|field| field.ty == "ArithFeedbackIndex")
        && ["lhs", "rhs"].iter().all(|name| has_field(op, name))
}

fn has_field(op: &InstructionDefinition, name: &str) -> bool {
    op.fields.iter().any(|field| rust_field_name(&field.name) == name)
}

fn value_source(op: &InstructionDefinition, name: &str) -> String {
    let field = op
        .fields
        .iter()
        .find(|field| rust_field_name(&field.name) == name)
        .expect("the instruction has the operand");
    let variant = match field.ty.as_str() {
        "Operand" => "Slot",
        "i32" => "Int32",
        ty => panic!("{} has a value of type {ty}", op.name),
    };
    format!("ValueSource::{variant}(*{name})")
}

fn generate_value_operand_predicates(mut w: impl Write, ops: &[InstructionDefinition]) -> GeneratorResult {
    writeln!(w, "impl OpCode {{")?;
    for (name, field) in [("binary", "dst"), ("jump", "true_target")] {
        let opcodes = ops
            .iter()
            .filter(|op| takes_values(op) && has_field(op, field))
            .map(|op| format!("OpCode::{}", op.name))
            .collect::<Vec<_>>();
        writeln!(w, "    pub fn has_{name}_operands(self) -> bool {{")?;
        writeln!(w, "        matches!(self, {})", opcodes.join(" | "))?;
        writeln!(w, "    }}")?;
    }
    writeln!(w, "}}")?;
    writeln!(w)?;
    Ok(())
}

fn generate_value_operand_methods(mut w: impl Write, ops: &[InstructionDefinition]) -> GeneratorResult {
    writeln!(
        w,
        "    pub fn binary_operands(&self) -> Option<(Operand, ValueSource, ValueSource)> {{"
    )?;
    writeln!(w, "        match self {{")?;
    for op in ops.iter().filter(|op| takes_values(op) && has_field(op, "dst")) {
        writeln!(
            w,
            "            Instruction::{} {{ dst, lhs, rhs, .. }} => Some((*dst, {}, {})),",
            op.name,
            value_source(op, "lhs"),
            value_source(op, "rhs")
        )?;
    }
    writeln!(w, "            _ => None,")?;
    writeln!(w, "        }}")?;
    writeln!(w, "    }}")?;
    writeln!(w)?;
    writeln!(
        w,
        "    pub fn jump_operands(&self) -> Option<(ValueSource, ValueSource, u32, u32)> {{"
    )?;
    writeln!(w, "        match self {{")?;
    for op in ops.iter().filter(|op| takes_values(op) && has_field(op, "true_target")) {
        writeln!(
            w,
            "            Instruction::{} {{ lhs, rhs, true_target, false_target, .. }} => Some(({}, {}, true_target.0, false_target.0)),",
            op.name,
            value_source(op, "lhs"),
            value_source(op, "rhs")
        )?;
    }
    writeln!(w, "            _ => None,")?;
    writeln!(w, "        }}")?;
    writeln!(w, "    }}")?;
    writeln!(w)?;
    Ok(())
}

/// The field types that name a property lookup cache.
const PROPERTY_LOOKUP_CACHE_TYPES: [&str; 2] = ["PropertyLookupCacheIndex", "ProfiledPropertyLookupCacheIndex"];

fn generate_property_lookup_cache_method(mut w: impl Write, ops: &[InstructionDefinition]) -> GeneratorResult {
    writeln!(
        w,
        "    /// The property lookup cache this instruction looks its property up in, whose entries compiled code may"
    )?;
    writeln!(
        w,
        "    /// speculate on as shape checks that exit with `ExitKind::BadShape`."
    )?;
    writeln!(w, "    pub fn property_lookup_cache(&self) -> Option<u32> {{")?;
    writeln!(w, "        match self {{")?;
    let mut arms = 0;
    for op in ops {
        let caches = op
            .fields
            .iter()
            .filter(|field| PROPERTY_LOOKUP_CACHE_TYPES.contains(&field.ty.as_str()))
            .map(|field| rust_field_name(&field.name))
            .collect::<Vec<_>>();
        match caches.as_slice() {
            [] => continue,
            [cache] => writeln!(
                w,
                "            Instruction::{} {{ {cache}, .. }} => Some(*{cache}),",
                op.name
            )?,
            _ => panic!("{} has more than one property lookup cache", op.name),
        }
        arms += 1;
    }
    assert!(arms > 0, "no instruction has a property lookup cache");
    writeln!(w, "            _ => None,")?;
    writeln!(w, "        }}")?;
    writeln!(w, "    }}")?;
    writeln!(w)?;
    Ok(())
}

/// The field types that name a feedback slot, with the field of `FeedbackSlots` for each.
const FEEDBACK_KINDS: [(&str, &str); 5] = [
    ("ArithFeedbackIndex", "arith"),
    ("ValueFeedbackIndex", "value"),
    ("CallFeedbackIndex", "call"),
    ("KeyedFeedbackIndex", "keyed"),
    ("ProfiledPropertyLookupCacheIndex", "cache_value"),
];

fn generate_feedback_slots_method(mut w: impl Write, ops: &[InstructionDefinition]) -> GeneratorResult {
    writeln!(
        w,
        "    /// The interpreter feedback slots this instruction records into."
    )?;
    writeln!(w, "    pub fn feedback_slots(&self) -> FeedbackSlots {{")?;
    writeln!(w, "        match self {{")?;
    for op in ops {
        let feedback_fields = op
            .fields
            .iter()
            .filter_map(|field| {
                FEEDBACK_KINDS
                    .iter()
                    .find(|(ty, _)| *ty == field.ty)
                    .map(|(_, kind)| (rust_field_name(&field.name), *kind))
            })
            .collect::<Vec<_>>();
        if feedback_fields.is_empty() {
            continue;
        }
        let bindings = feedback_fields
            .iter()
            .map(|(name, _)| name.clone())
            .collect::<Vec<_>>()
            .join(", ");
        let slots = feedback_fields
            .iter()
            .map(|(name, kind)| match *kind {
                // NB: Cache indices take two bytes in the bytecode.
                "cache_value" => format!("{kind}: u16::try_from(*{name}).ok()"),
                _ => format!("{kind}: Some(*{name})"),
            })
            .collect::<Vec<_>>()
            .join(", ");
        writeln!(
            w,
            "            Instruction::{} {{ {bindings}, .. }} => FeedbackSlots {{ {slots}, ..FeedbackSlots::default() }},",
            op.name
        )?;
    }
    writeln!(w, "            _ => FeedbackSlots::default(),")?;
    writeln!(w, "        }}")?;
    writeln!(w, "    }}")?;
    writeln!(w)?;
    Ok(())
}

fn generate_feedback_slots_from_bytes_function(mut w: impl Write, ops: &[InstructionDefinition]) -> GeneratorResult {
    writeln!(
        w,
        "/// The interpreter feedback slots that the instruction with `opcode` at `bytes[at..]` records into. Reads"
    )?;
    writeln!(
        w,
        "/// nothing else of the instruction. The caller has checked that the whole instruction lies within `bytes`."
    )?;
    writeln!(
        w,
        "fn feedback_slots_from_bytes(opcode: u8, bytes: &[u8], at: usize) -> FeedbackSlots {{"
    )?;
    writeln!(w, "    match opcode {{")?;
    for (i, op) in ops.iter().enumerate() {
        // NB: Every kind of feedback slot index, cache indices too, takes two bytes in the bytecode.
        let slots = op
            .fields
            .iter()
            .filter_map(|field| {
                FEEDBACK_KINDS.iter().find(|(ty, _)| *ty == field.ty).map(|(_, kind)| {
                    assert_eq!(
                        field_type_info(&field.ty).size,
                        2,
                        "feedback slot indices take two bytes"
                    );
                    let offset = field.offset;
                    format!("{kind}: Some({READER}read_u16(bytes, at + {offset}))")
                })
            })
            .collect::<Vec<_>>();
        if slots.is_empty() {
            continue;
        }
        writeln!(
            w,
            "        {i} => FeedbackSlots {{ {}, ..FeedbackSlots::default() }}, // {}",
            slots.join(", "),
            op.name
        )?;
    }
    writeln!(w, "        _ => FeedbackSlots::default(),")?;
    writeln!(w, "    }}")?;
    writeln!(w, "}}")?;
    writeln!(w)?;
    Ok(())
}

fn generate_rust_code(mut w: impl Write, ops: &[InstructionDefinition], record_form_only: bool) -> GeneratorResult {
    writeln!(w, "// @generated from Libraries/LibJS/Interpreter/interpreter.flap")?;
    writeln!(w, "// Do not edit manually.")?;
    writeln!(w)?;

    generate_opcode_enum(&mut w, ops)?;
    generate_num_opcodes_const(&mut w, ops)?;
    generate_opcode_impl(&mut w, ops)?;
    generate_value_operand_predicates(&mut w, ops)?;
    generate_instruction_enum(&mut w, ops, "Debug, Clone, Copy, PartialEq, Eq")?;
    generate_instruction_length_from_bytes(&mut w, ops, "DecodeErrorKind")?;
    generate_decode_function(&mut w, ops)?;
    generate_feedback_slots_from_bytes_function(&mut w, ops)?;
    generate_slow_path_layout_function(&mut w, ops, record_form_only)?;

    writeln!(w, "impl Instruction<'_> {{")?;
    generate_opcode_method(&mut w, ops)?;
    generate_for_each_operand_method(&mut w, ops)?;
    generate_for_each_jump_target_method(&mut w, ops)?;
    generate_feedback_slots_method(&mut w, ops)?;
    generate_property_lookup_cache_method(&mut w, ops)?;
    generate_value_operand_methods(&mut w, ops)?;
    writeln!(w, "}}")?;
    writeln!(w)?;

    // The encoder lets the unit tests build instruction streams from typed instructions.
    writeln!(w, "#[cfg(test)]")?;
    writeln!(w, "#[allow(dead_code)]")?;
    writeln!(w, "impl Instruction<'_> {{")?;
    generate_encode_method(&mut w, ops, "encode_with", "TestEncoder<'_>")?;
    writeln!(
        w,
        "    pub fn encode(&self, bytes: &mut Vec<u8>) {{ self.encode_with(&mut TestEncoder {{ bytes }}); }}"
    )?;
    writeln!(w, "}}")?;
    writeln!(w)?;
    writeln!(w, "#[cfg(test)]")?;
    writeln!(w, "pub struct TestEncoder<'a> {{ bytes: &'a mut Vec<u8> }}")?;
    writeln!(w)?;
    writeln!(w, "#[cfg(test)]")?;
    writeln!(w, "impl TestEncoder<'_> {{")?;
    writeln!(
        w,
        "    fn operand(&mut self, operand: Operand, _: usize) -> u32 {{ operand.raw() }}"
    )?;
    writeln!(w, "    fn note_label(&mut self, _: usize) {{}}")?;
    writeln!(w, "}}")?;
    Ok(())
}

fn main() -> GeneratorResult {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?);
    let flap_path = manifest_dir.join("../../Interpreter/interpreter.flap");

    println!("cargo:rerun-if-changed={}", flap_path.display());
    println!("cargo:rerun-if-changed=build.rs");

    let out_dir = PathBuf::from(env::var("OUT_DIR")?);
    let instruction_set = InstructionSet::load(&flap_path)?;
    let file = fs::File::create(out_dir.join("decoder_generated.rs"))?;
    let mut writer = BufWriter::new(file);
    // Like flapc, which gives COFF targets the record form of every slow path.
    let record_form_only = env::var("CARGO_CFG_TARGET_OS")? == "windows";
    generate_rust_code(&mut writer, &instruction_set.ops, record_form_only)?;
    writer.flush()?;
    Ok(())
}
