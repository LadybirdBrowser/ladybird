/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Flap handler metadata and instruction layout computation.
//!
//! Used by both `Libraries/LibJS/Rust/build.rs` (bytecode codegen) and
//! `Libraries/LibJS/Flap` (interpreter codegen) to ensure a single source
//! of truth for instruction names, fields, offsets, and sizes.

pub use crate::types::ParameterMode;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    /// Offset in the encoded instruction, including the opcode byte.
    pub offset: usize,
    pub name: String,
    pub ty: String,
    pub is_array: bool,
    pub mode: ParameterMode,
}

/// One `Value` of the `op::NameValues` record of an operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlowPathField {
    /// The name of the bytecode field that holds the operand.
    pub name: String,
    pub instruction_offset: usize,
    pub value_offset: usize,
    pub mode: ParameterMode,
    pub optional: bool,
}

/// The variable-length input operands that end an `op::NameValues` record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlowPathArray {
    /// The name of the bytecode field that holds the operands.
    pub name: String,
    pub instruction_offset: usize,
    /// The instruction offset of the operand count, which is one byte.
    pub count_offset: usize,
    pub optional: bool,
}

/// The `op::NameValues` record of an operation: one `Value` per scalar operand
/// field in declaration order, followed by the variable-length operands.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SlowPathLayout {
    pub fields: Vec<SlowPathField>,
    pub array: Option<SlowPathArray>,
}

/// How an operation's slow path receives its operands and returns its outputs.
///
/// The control word every form returns is the runtime's `SlowPathControl`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlowPathAbi {
    /// `AsmSlowPathResult f(VM*, u32 pc, op::Name const*, Value inputs...)`,
    /// where `AsmSlowPathResult` is `{ i64 control; u64 value; }` returned in
    /// two registers and `value` is the encoded output, if there is one.
    Scalar,
    /// `i64 f(VM*, u32 pc, op::Name const*, op::NameValues& outputs, Value inputs...)`,
    /// where the inputs include input/output operands.
    Mixed,
    /// `i64 f(VM*, u32 pc, op::Name const*, op::NameValues& values)`.
    Record,
}

impl SlowPathLayout {
    /// Classify the slow-path call of this operation, where `record_form_only`
    /// is set for targets that always pass a record, which is what Windows does.
    pub fn abi(&self, record_form_only: bool) -> SlowPathAbi {
        if record_form_only || self.array.is_some() {
            SlowPathAbi::Record
        } else if self.uses_scalar_arguments() {
            SlowPathAbi::Scalar
        } else {
            SlowPathAbi::Mixed
        }
    }

    fn uses_scalar_arguments(&self) -> bool {
        self.array.is_none()
            && self
                .fields
                .iter()
                .filter(|field| field.mode == ParameterMode::Out)
                .count()
                <= 1
            && self
                .fields
                .iter()
                .all(|field| field.mode == ParameterMode::In || (field.mode == ParameterMode::Out && !field.optional))
    }

    pub fn new(op: &InstructionDefinition) -> Self {
        // Match the generated op::NameValues record: one Value per scalar operand,
        // followed by the variable-length input operands. Non-value metadata
        // remains in the instruction and is not copied into this record.
        let mut layout = Self::default();
        for field in &op.fields {
            if field.ty != "Operand" && field.ty != "Optional<Operand>" {
                continue;
            }
            let optional = field.ty == "Optional<Operand>";
            if field.is_array {
                let array = op.array.as_ref().expect("operand array has a count");
                layout.array = Some(SlowPathArray {
                    name: field.name.clone(),
                    instruction_offset: field.offset,
                    count_offset: op.fields[array.count_field_index].offset,
                    optional,
                });
            } else {
                layout.fields.push(SlowPathField {
                    name: field.name.clone(),
                    instruction_offset: field.offset,
                    value_offset: layout.fields.len() * 8,
                    mode: field.mode,
                    optional,
                });
            }
        }
        layout
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Specialization {
    pub bytecode: String,
    /// Input operands encoded inline as Int32 values.
    pub parameters: Vec<String>,
    pub name: Option<String>,
}

#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct InstructionDefinition {
    pub name: String,
    pub fields: Vec<Field>,
    /// The instruction ends a basic block (`@terminator`).
    pub is_terminator: bool,
    /// The terminator may also continue with the next instruction, like a
    /// conditional jump with a single target (`@fallthrough`).
    pub falls_through: bool,
    /// The handler whose loop back edge this instruction implements.
    pub loop_variant_of: Option<String>,
    /// Number of bytes before the trailing array, or the whole instruction if there is none.
    pub fixed_size: usize,
    pub array: Option<ArrayLayout>,
    /// The opcode a raw-bytes instruction dispatches on (`@opcode(...)`).
    pub opcode: Option<RawOpcode>,
    /// The handler runs every opcode that has no handler of its own
    /// (`@fallback`).
    pub is_fallback: bool,
}

impl InstructionDefinition {
    /// The fields supplied by the bytecode generator. A trailing slice carries its own count.
    pub fn typed_fields(&self) -> impl Iterator<Item = &Field> {
        let count = self.array.as_ref().map(|array| array.count_field_index);
        self.fields
            .iter()
            .enumerate()
            .filter_map(move |(index, field)| (Some(index) != count).then_some(field))
    }

    pub fn can_fall_through(&self) -> bool {
        !self.is_terminator || self.falls_through
    }
}

/// The encoding of a raw-bytes instruction: a primary opcode byte, or a prefix
/// byte followed by a LEB128 sub-opcode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RawOpcode {
    Primary(u8),
    Prefixed { prefix: u8, sub_opcode: u32 },
}

#[derive(Debug, Clone)]
pub struct ArrayLayout {
    pub field_index: usize,
    pub count_field_index: usize,
    pub element_size: usize,
}

/// The type of an instruction field. Instructions are packed, so fields have no alignment.
pub struct FieldType {
    pub rust_type: &'static str,
    pub size: usize,
    pub kind: &'static str,
}

impl From<(&'static str, usize, &'static str)> for FieldType {
    fn from(v: (&'static str, usize, &'static str)) -> Self {
        Self {
            rust_type: v.0,
            size: v.1,
            kind: v.2,
        }
    }
}

/// How many bytes an operand takes in an instruction.
pub const OPERAND_SIZE: usize = 1;
/// The encoding of an absent optional operand.
pub const NO_OPERAND: i64 = u8::MAX as i64;

fn try_field_type_info(ty: &str) -> Option<FieldType> {
    Some(
        match ty {
            "bool" => ("bool", 1, "bool"),
            "u8" => ("u32", 1, "byte_count"),
            "u16" => ("u16", 2, "u16"),
            "i32" => ("i32", 4, "i32"),
            "u32" => ("u32", 4, "u32"),
            "u64" => ("u64", 8, "u64"),
            "Operand" => ("Operand", OPERAND_SIZE, "operand"),
            "Optional<Operand>" => ("Option<Operand>", OPERAND_SIZE, "optional_operand"),
            "Label" => ("Label", 4, "label"),
            "IdentifierTableIndex" => ("IdentifierTableIndex", 2, "u32_newtype"),
            "Optional<IdentifierTableIndex>" => ("Option<IdentifierTableIndex>", 2, "optional_u32_newtype"),
            "PropertyKeyTableIndex" => ("PropertyKeyTableIndex", 2, "u32_newtype"),
            "StringTableIndex" => ("StringTableIndex", 2, "u32_newtype"),
            "Optional<StringTableIndex>" => ("Option<StringTableIndex>", 2, "optional_u32_newtype"),
            "EnvironmentCoordinate" => ("EnvironmentCoordinate", 3, "env_coord"),
            "Builtin" | "Completion::Type" | "GetIteratorMode" | "PutKind" | "ArgumentsKind" | "FunctionNamePrefix" => {
                ("u8", 1, "u8")
            }
            "Value" => ("u64", 8, "u64"),
            "PropertyLookupCacheIndex"
            | "ProfiledPropertyLookupCacheIndex"
            | "GlobalVariableCacheIndex"
            | "EnvironmentCoordinateCacheIndex"
            | "ObjectShapeCacheIndex" => ("u32", 2, "cache_index"),
            // NB: The sites of these are rare and they cannot share a slot, so they stay wide.
            "TemplateObjectCacheIndex" | "ObjectPropertyIteratorCacheIndex" => ("u32", 4, "u32"),
            "ArithFeedbackIndex" | "CallFeedbackIndex" | "KeyedFeedbackIndex" | "ValueFeedbackIndex" => {
                ("u16", 2, "u16")
            }
            _ => return None,
        }
        .into(),
    )
}

pub fn field_type_info(ty: &str) -> FieldType {
    try_field_type_info(ty).unwrap_or_else(|| panic!("Unknown field type: {ty}"))
}

pub fn round_up(value: usize, align: usize) -> usize {
    assert!(align.is_power_of_two());
    value.checked_add(align - 1).expect("layout size overflow") & !(align - 1)
}

fn count_field_index(op: &InstructionDefinition, array_field: &Field) -> Option<usize> {
    let plural = format!("{}_count", array_field.name);
    let singular = array_field.name.strip_suffix('s').map(|name| format!("{name}_count"));
    op.fields.iter().position(|field| {
        !field.is_array
            && (field.ty == "u32" || field.ty == "u8")
            && (field.name == plural || singular.as_ref().is_some_and(|name| field.name == *name))
    })
}

pub(crate) fn validate_op(op: &mut InstructionDefinition) -> Result<(), String> {
    if op.falls_through && !op.is_terminator {
        return Err(format!("handler '{}' is @fallthrough but not @terminator", op.name));
    }
    op.fixed_size = 1; // The opcode.
    op.array = None;
    for index in 0..op.fields.len() {
        op.fields[index].offset = op.fixed_size;
        let field = &op.fields[index];
        if op.fields[..index].iter().any(|other| other.name == field.name) {
            return Err(format!("duplicate handler parameter '{}'", &field.name[2..]));
        }
        let info = try_field_type_info(&field.ty)
            .ok_or_else(|| format!("unknown encoded handler parameter type '{}'", field.ty))?;
        if !field.is_array {
            op.fixed_size = op
                .fixed_size
                .checked_add(info.size)
                .ok_or_else(|| format!("layout of op '{}' overflows usize", op.name))?;
            continue;
        }
        if index + 1 != op.fields.len() {
            return Err(format!(
                "flexible array field '{}' in op '{}' must be last",
                field.name, op.name
            ));
        }
        let count_field_index = count_field_index(op, field).ok_or_else(|| {
            format!(
                "array field '{}' in op '{}' requires a matching u8 or u32 count field",
                field.name, op.name
            )
        })?;
        if field.ty == "Operand" && op.fields[count_field_index].ty != "u8" {
            return Err(format!(
                "operand array field '{}' in op '{}' requires a u8 count field",
                field.name, op.name
            ));
        }
        op.array = Some(ArrayLayout {
            field_index: index,
            count_field_index,
            element_size: info.size,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frontend::parser::parse_program;

    #[test]
    fn lays_out_explicit_helper_values_with_operand_modes() {
        let ops = parse_program(
            "test.flap",
            "handler Call(dst: out Operand, callee: in Operand, state: inout Optional<Operand>, argument_count: u8, arguments: Operand[]) = call_slow_path(call);",
        )
        .unwrap().ops;
        let op = &ops[0];
        let layout = SlowPathLayout::new(op);
        assert_eq!(layout.abi(false), SlowPathAbi::Record);
        assert_eq!(layout.fields.len(), 3);
        for (index, (name, mode)) in [
            ("m_dst", ParameterMode::Out),
            ("m_callee", ParameterMode::In),
            ("m_state", ParameterMode::InOut),
        ]
        .into_iter()
        .enumerate()
        {
            assert_eq!(layout.fields[index].name, name);
            assert_eq!(layout.fields[index].instruction_offset, op.fields[index].offset);
            assert_eq!(layout.fields[index].value_offset, index * 8);
            assert_eq!(layout.fields[index].mode, mode);
            assert_eq!(layout.fields[index].optional, index == 2);
        }
        assert_eq!(
            layout.array,
            Some(SlowPathArray {
                name: "m_arguments".to_string(),
                instruction_offset: op.fields[4].offset,
                count_offset: op.fields[3].offset,
                optional: false,
            })
        );
    }

    #[test]
    fn uses_scalar_arguments_for_at_most_one_required_output_without_inout_operands() {
        let ops = parse_program(
            "test.flap",
            "handler Get(dst: out Operand, base: Operand, property: Optional<Operand>) { dispatch_next; }\nhandler Update(dst: out Operand, src: inout Operand) { dispatch_next; }\nhandler OptionalOutput(dst: out Optional<Operand>) { dispatch_next; }\nhandler Put(base: Operand, value: Operand) { dispatch_next; }",
        ).unwrap().ops;
        assert_eq!(SlowPathLayout::new(&ops[0]).abi(false), SlowPathAbi::Scalar);
        assert_eq!(SlowPathLayout::new(&ops[1]).abi(false), SlowPathAbi::Mixed);
        assert_eq!(SlowPathLayout::new(&ops[2]).abi(false), SlowPathAbi::Mixed);
        assert_eq!(SlowPathLayout::new(&ops[3]).abi(false), SlowPathAbi::Scalar);
        for op in &ops {
            assert_eq!(SlowPathLayout::new(op).abi(true), SlowPathAbi::Record);
        }
    }

    #[test]
    fn parses_operations_fields_and_annotations() {
        let ops = parse_program(
            "interpreter.flap",
            r#"
handler Call(
    argument_count: u8,
    arguments: Operand[]
) @terminator = call_slow_path(call);
"#,
        )
        .unwrap()
        .ops;

        assert_eq!(ops.len(), 1);
        assert_eq!(ops[0].name, "Call");
        assert!(ops[0].is_terminator);
        assert!(!ops[0].falls_through);
        assert_eq!(ops[0].fields.len(), 2);
        assert!(ops[0].fields[1].is_array);
    }

    #[test]
    fn preserves_encoded_fields_and_annotations_across_lines() {
        let program = parse_program(
            "test.flap",
            r#"
handler Read(
    value: out Optional < Operand >,
    name: Optional< # The name need not be present.
        IdentifierTableIndex >,
    target: BytecodeOffset
)
    @terminator
    @fallthrough
    { dispatch_next; }
handler Extended()
    @opcode(0xfc,
            0x1234)
    { exit; }
"#,
        )
        .unwrap();
        let read = &program.ops[0];
        assert!(read.is_terminator && read.falls_through);
        assert_eq!(read.fields[0].mode, ParameterMode::Out);
        assert_eq!(read.fields[0].ty, "Optional<Operand>");
        assert_eq!(read.fields[1].ty, "Optional<IdentifierTableIndex>");
        assert_eq!(read.fields[2].ty, "Label");
        assert_eq!(
            program.ops[1].opcode,
            Some(RawOpcode::Prefixed {
                prefix: 0xfc,
                sub_opcode: 0x1234
            })
        );
    }

    #[test]
    fn typed_instructions_get_the_count_from_their_slice() {
        let program = parse_program(
            "test.flap",
            r#"
handler Call(argument_count: u8, feedback: u16, arguments: Operand[]) { dispatch_next; }
handler Array(element_count: u32, elements: Value[]) { dispatch_next; }
"#,
        )
        .unwrap();
        let typed_field_names = |index: usize| {
            program.ops[index]
                .typed_fields()
                .map(|field| field.name.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(typed_field_names(0), ["m_feedback", "m_arguments"]);
        assert_eq!(typed_field_names(1), ["m_elements"]);
    }

    #[test]
    fn derives_loop_handlers_and_their_specializations_in_opcode_order() {
        let mut program = parse_program(
            "test.flap",
            r#"
specialize Branch(condition: Int32);
handler Branch(condition: in Operand, target: BytecodeOffset)
    @terminator @fallthrough = branch(condition, target);
handler Jump(target: BytecodeOffset) @terminator = jump(target);
loop_variants(Jump, Branch) { count_loop_iteration(); }
"#,
        )
        .unwrap();
        program.expand_specializations().unwrap();
        let names = program.ops.iter().map(|op| op.name.as_str()).collect::<Vec<_>>();
        assert_eq!(
            names,
            [
                "Branch",
                "Jump",
                "JumpLoop",
                "BranchLoop",
                "BranchConditionInt32",
                "BranchLoopConditionInt32"
            ]
        );
        for (original, variant) in [(0, 3), (1, 2), (4, 5)] {
            let jump = &program.ops[original];
            let back_edge = &program.ops[variant];
            assert!(jump.loop_variant_of.is_none());
            assert!(back_edge.loop_variant_of.is_some());
            assert_eq!(jump.fixed_size, back_edge.fixed_size);
            assert_eq!(jump.fields, back_edge.fields);
            assert_eq!(jump.can_fall_through(), back_edge.can_fall_through());
        }
    }

    #[test]
    fn parses_fallthrough_terminators() {
        let ops = parse_program(
            "test.flap",
            "handler JumpTrue(condition: in Operand, target: BytecodeOffset) @terminator @fallthrough { dispatch_next; }\nhandler Jump(target: BytecodeOffset) @terminator = jump(target);",
        )
        .unwrap().ops;

        assert!(ops[0].is_terminator && ops[0].falls_through);
        assert!(ops[1].is_terminator && !ops[1].falls_through);
    }

    #[test]
    fn ignores_comments_in_handler_declarations() {
        let ops = parse_program(
            "test.flap",
            r#"
handler First(
    value: Value # Ignore unmatched ( and @terminator.
) # This is not an @terminator annotation.
{ dispatch_next; }
handler Second() { dispatch_next; }
"#,
        )
        .unwrap()
        .ops;

        assert_eq!(ops.len(), 2);
        assert!(!ops[0].is_terminator);
    }

    #[test]
    fn parses_current_interpreter_handlers() {
        let ops = parse_program(
            "Libraries/LibJS/Interpreter/interpreter.flap",
            include_str!("../../Interpreter/interpreter.flap"),
        )
        .unwrap()
        .ops;

        assert!(ops.len() > 100);
    }

    #[test]
    fn parses_specializations() {
        let specializations = parse_program(
            "test.flap",
            r#"
specialize Add(rhs: Int32);
specialize JumpTrue(
    condition: Int32) as HotLoop;
"#,
        )
        .unwrap()
        .specializations;

        assert_eq!(specializations.len(), 2);
        assert_eq!(specializations[0].bytecode, "Add");
        assert_eq!(specializations[0].parameters, ["rhs"]);
        assert_eq!(specializations[1].name.as_deref(), Some("HotLoop"));
    }

    #[test]
    fn ignores_comments_in_multiline_specializations() {
        let specializations = parse_program(
            "test.flap",
            r#"
specialize JumpLessThan( # Only the right-hand side is constant.
    rhs: Int32); # End the declaration.
"#,
        )
        .unwrap()
        .specializations;

        assert_eq!(specializations.len(), 1);
        assert_eq!(specializations[0].parameters.len(), 1);
    }

    #[test]
    fn rejects_invalid_specialization_declarations() {
        for (source, message) in [
            (
                "specialize Add() as AddAlias;",
                "a specialization requires at least one parameter",
            ),
            ("specialize Add(rhs: Mystery);", "unknown specialization constraint"),
            ("specialize Add(rhs: Int32)", "expected ';'"),
        ] {
            let error = parse_program("broken.flap", source).unwrap_err();
            assert!(error.message.contains(message), "expected '{message}', got '{error}'");
        }
    }

    #[test]
    fn reports_structured_parse_errors() {
        let error = parse_program("broken.flap", "handler Add(value: Mystery) { dispatch_next; }\n").unwrap_err();

        assert_eq!(error.filename, "broken.flap");
        assert_eq!(error.span.start.line, 1);
        assert_eq!(error.span.start.column, 20);
        assert_eq!(error.message, "unknown type 'Mystery'");
        assert_eq!(error.to_string(), "broken.flap:1:20: error: unknown type 'Mystery'");
    }

    #[test]
    fn parses_single_byte_mutations_without_panicking() {
        let seed = b"handler Add(value: Value, length: u32) { dispatch_next; }\n";
        for index in 0..seed.len() {
            for replacement in *b" \n<:[]0a" {
                let mut mutated = seed.to_vec();
                mutated[index] = replacement;
                let source = std::str::from_utf8(&mutated).unwrap();
                let _ = parse_program("mutated.flap", source);
            }
        }
    }

    #[test]
    fn rejects_malformed_definitions() {
        for (source, message) in [
            ("handler Bad() @opcode(0x100) { exit; }", "does not fit in a byte"),
            ("handler Bad() @opcode(0xfc, 0x100000000) { exit; }", "is too large"),
            ("handler Bad() @opcode(1) @opcode(2) { exit; }", "duplicate @opcode"),
            ("handler Bad() @opcode(1", "expected ')'"),
            ("loop_variants(Missing) { count(); }", "unknown jump handler"),
            (
                "handler End() @terminator { exit; } loop_variants(End) { count(); }",
                "must be a jump with a target",
            ),
            ("handler Open(\n", "expected parameter name"),
            ("handler Missing { dispatch_next; }\n", "expected '('"),
            ("handler 42() { dispatch_next; }\n", "expected handler name"),
            ("handler Bad(42: u32) { dispatch_next; }\n", "expected parameter name"),
            (
                "handler First() { dispatch_next; }\nhandler First() { dispatch_next; }\n",
                "duplicate handler 'First'",
            ),
            (
                "handler Fields(value: u32, value: u64) { dispatch_next; }\n",
                "duplicate handler parameter 'value'",
            ),
            (
                "handler Fall() @fallthrough { dispatch_next; }\n",
                "is @fallthrough but not @terminator",
            ),
            (
                "handler Array(values: Value[]) { dispatch_next; }\n",
                "requires a matching u8 or u32 count field",
            ),
            (
                "handler Call(argument_count: u32, arguments: Operand[]) { dispatch_next; }\n",
                "requires a u8 count field",
            ),
            (
                "handler Array(length: u32, value_count: u32, values: Value[], tail: u32) { dispatch_next; }\n",
                "must be last",
            ),
        ] {
            let error = parse_program("broken.flap", source).unwrap_err();
            assert!(
                error.message.contains(message),
                "expected '{message}', got '{}'",
                error.message
            );
        }
    }
}
