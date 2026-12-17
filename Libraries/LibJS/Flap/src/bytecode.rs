/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Prepared bytecode metadata used by reusable handler lowering.

use crate::metadata::InstructionDefinition;
use crate::types::Type;

/// The identity of a handler parameter that names a bytecode field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct BytecodeFieldId(u32);

impl BytecodeFieldId {
    pub(crate) fn new(index: usize) -> Self {
        Self(u32::try_from(index).expect("Flap handler parameter count fits in u32"))
    }

    pub(crate) fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Debug)]
struct FieldLayout {
    name: String,
    offset: Option<usize>,
}

/// Bytecode layout data aligned with one prepared handler's parameters.
#[derive(Debug)]
pub(crate) struct HandlerLayout {
    pub(crate) size: Option<usize>,
    pub(crate) slow_path: Option<crate::metadata::SlowPathLayout>,
    fields: Vec<FieldLayout>,
}

impl HandlerLayout {
    pub(crate) fn new(
        handler_name: &str,
        parameter_names: &[String],
        parameter_types: &[Type],
        op: Option<&InstructionDefinition>,
    ) -> Result<Self, String> {
        if parameter_names.len() != parameter_types.len() {
            return Err(format!(
                "handler '{handler_name}' has {} parameter names but {} parameter types",
                parameter_names.len(),
                parameter_types.len()
            ));
        }
        let fields = parameter_names
            .iter()
            .zip(parameter_types)
            .map(|(name, parameter_type)| {
                let name = bytecode_field_name(name);
                let offset = if let Some(op) = op {
                    let field = op
                        .fields
                        .iter()
                        .find(|field| field.name == name)
                        .ok_or_else(|| format!("handler parameter '{name}' does not name a bytecode field"))?;
                    if !bytecode_field_type_matches(field, parameter_type) {
                        return Err(format!(
                            "handler parameter '{name}' has type {parameter_type}, but bytecode field '{}.{name}' has type {}",
                            op.name,
                            bytecode_field_type_name(field),
                        ));
                    }
                    Some(field.offset)
                } else {
                    None
                };
                Ok(FieldLayout { offset, name })
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            size: op.filter(|op| op.array.is_none()).map(|op| op.fixed_size),
            slow_path: op.map(crate::metadata::SlowPathLayout::new),
            fields,
        })
    }

    pub(crate) fn field_name(&self, field: BytecodeFieldId) -> &str {
        &self.fields[field.index()].name
    }

    pub(crate) fn field_offset(&self, field: BytecodeFieldId) -> Option<usize> {
        self.fields[field.index()].offset
    }
}

fn bytecode_field_name(name: &str) -> String {
    name.strip_prefix("m_")
        .map_or_else(|| format!("m_{name}"), |_| name.to_string())
}

fn bytecode_field_type_name(field: &crate::metadata::Field) -> String {
    if field.is_array {
        format!("{}[]", field.ty)
    } else {
        field.ty.clone()
    }
}

fn bytecode_field_type_matches(field: &crate::metadata::Field, parameter_type: &Type) -> bool {
    if field.is_array {
        return match field.ty.as_str() {
            "Operand" | "Optional<Operand>" => *parameter_type == Type::Sequence(Box::new(Type::U8)),
            "Value" => *parameter_type == Type::Sequence(Box::new(Type::Value)),
            _ => false,
        };
    }
    match field.ty.as_str() {
        "bool" => *parameter_type == Type::Bool || *parameter_type == Type::U8,
        "u8" => *parameter_type == Type::U8,
        "u16" => *parameter_type == Type::U16,
        "u32" | "ObjectPropertyIteratorCacheIndex" | "TemplateObjectCacheIndex" => *parameter_type == Type::U32,
        "IdentifierTableIndex"
        | "PropertyKeyTableIndex"
        | "StringTableIndex"
        | "Optional<IdentifierTableIndex>"
        | "Optional<StringTableIndex>" => *parameter_type == Type::U16,
        "ArithFeedbackIndex" => *parameter_type == Type::ArithFeedbackIndex,
        "ValueFeedbackIndex" => *parameter_type == Type::ValueFeedbackIndex,
        "CallFeedbackIndex" => *parameter_type == Type::CallFeedbackIndex,
        "KeyedFeedbackIndex" => *parameter_type == Type::KeyedFeedbackIndex,
        "u64" => *parameter_type == Type::U64,
        "i32" => *parameter_type == Type::InlineInt32,
        "Operand" | "Optional<Operand>" => *parameter_type == Type::Operand,
        "Label" => *parameter_type == Type::BytecodeOffset,
        "EnvironmentCoordinate" => *parameter_type == Type::EnvironmentCoordinate,
        "EnvironmentCoordinateCacheIndex" => *parameter_type == Type::EnvironmentCoordinateCacheIndex,
        "ObjectShapeCacheIndex" => *parameter_type == Type::ObjectShapeCacheIndex,
        "GlobalVariableCacheIndex" => *parameter_type == Type::GlobalVariableCacheIndex,
        "PropertyLookupCacheIndex" => *parameter_type == Type::PropertyLookupCacheIndex,
        "ProfiledPropertyLookupCacheIndex" => *parameter_type == Type::ProfiledPropertyLookupCacheIndex,
        "Completion::Type" | "GetIteratorMode" | "PutKind" | "ArgumentsKind" | "FunctionNamePrefix" => {
            *parameter_type == Type::U8
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frontend::parser::parse_program;

    #[test]
    fn aligns_layout_offsets_with_handler_parameters() {
        let mut op = parse_program(
            "test.flap",
            "handler Add(lhs: Operand, rhs: Operand) { dispatch_next; }\n",
        )
        .unwrap()
        .ops
        .remove(0);
        op.fields[0].offset = 4;
        op.fields[1].offset = 8;
        op.fixed_size = 12;
        let prepared = HandlerLayout::new(
            "Add",
            &["lhs".to_string(), "m_rhs".to_string()],
            &[Type::Operand, Type::Operand],
            Some(&op),
        )
        .unwrap();

        assert_eq!(prepared.size, Some(12));
        assert_eq!(prepared.field_offset(BytecodeFieldId::new(0)), Some(4));
        assert_eq!(prepared.field_offset(BytecodeFieldId::new(1)), Some(8));
        assert_eq!(prepared.field_name(BytecodeFieldId::new(1)), "m_rhs");
    }

    #[test]
    fn rejects_unrelated_index_types_as_property_lookup_cache_indices() {
        let op = parse_program(
            "test.flap",
            "handler Get(cache: PropertyKeyTableIndex) { dispatch_next; }\n",
        )
        .unwrap()
        .ops
        .remove(0);
        let error = HandlerLayout::new(
            "Get",
            &["cache".to_string()],
            &[Type::PropertyLookupCacheIndex],
            Some(&op),
        )
        .unwrap_err();

        assert!(
            error.contains(
                "handler parameter 'm_cache' has type PropertyLookupCacheIndex, but bytecode field 'Get.m_cache' has type PropertyKeyTableIndex"
            ),
            "{error}"
        );
    }

    #[test]
    fn accepts_inline_int32_handler_parameters() {
        let op = parse_program("test.flap", "handler AddInt32(rhs: Int32) { dispatch_next; }\n")
            .unwrap()
            .ops
            .remove(0);

        HandlerLayout::new("AddInt32", &["rhs".to_string()], &[Type::InlineInt32], Some(&op)).unwrap();
    }

    #[test]
    fn rejects_wide_put_kind_handler_parameters() {
        let op = parse_program("test.flap", "handler Put(kind: PutKind) { dispatch_next; }\n")
            .unwrap()
            .ops
            .remove(0);
        let error = HandlerLayout::new("Put", &["kind".to_string()], &[Type::U32], Some(&op)).unwrap_err();

        assert!(
            error.contains("handler parameter 'm_kind' has type u32, but bytecode field 'Put.m_kind' has type PutKind"),
            "{error}"
        );
    }

    #[test]
    fn rejects_mismatched_handler_parameter_metadata_before_field_types() {
        let op = parse_program("test.flap", "handler Put(kind: PutKind) { dispatch_next; }\n")
            .unwrap()
            .ops
            .remove(0);
        let error = HandlerLayout::new(
            "Put",
            &["kind".to_string(), "extra".to_string()],
            &[Type::U32],
            Some(&op),
        )
        .unwrap_err();

        assert_eq!(error, "handler 'Put' has 2 parameter names but 1 parameter types");
    }
}
