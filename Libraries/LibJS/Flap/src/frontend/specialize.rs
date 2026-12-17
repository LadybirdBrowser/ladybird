/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Expansion of declarative bytecode specializations.

use super::ast::Declaration;
use super::parser::ParsedProgram;
use crate::metadata::{Specialization, validate_op};
use crate::types::{ParameterMode, Type};

fn specialization_name(specialization: &Specialization) -> String {
    if let Some(name) = &specialization.name {
        return name.clone();
    }
    let mut name = specialization.bytecode.clone();
    for parameter in &specialization.parameters {
        name.push_str(&parameter[..1].to_ascii_uppercase());
        name.push_str(&parameter[1..]);
        name.push_str("Int32");
    }
    name
}

impl ParsedProgram {
    /// Adds a copy of the handler and of its instruction for each specialization, with inline Int32 operands.
    pub(crate) fn expand_specializations(&mut self) -> Result<(), String> {
        let base_count = self.ops.len();
        for specialization in &self.specializations {
            let handlers = self
                .ast
                .declarations
                .iter()
                .filter_map(|declaration| match declaration {
                    Declaration::Handler(handler) => Some(handler),
                    Declaration::InlineFunction(_) => None,
                });
            let Some((handler, op)) = handlers
                .zip(&self.ops[..base_count])
                .find(|(_, op)| op.name == specialization.bytecode)
            else {
                return Err(format!(
                    "specialization references unknown bytecode '{}'",
                    specialization.bytecode
                ));
            };
            let mut handler = handler.clone();
            let mut op = op.clone();
            for (index, name) in specialization.parameters.iter().enumerate() {
                if specialization.parameters[..index].contains(name) {
                    return Err(format!("specialization repeats parameter '{}.{name}'", op.name));
                }
                let Some((parameter, field)) = handler
                    .parameters
                    .iter_mut()
                    .zip(&mut op.fields)
                    .find(|(parameter, _)| parameter.name == *name)
                else {
                    return Err(format!(
                        "specialization parameter '{}.{name}' does not name a bytecode field",
                        op.name
                    ));
                };
                if field.ty != "Operand" || field.is_array {
                    return Err(format!(
                        "constant constraint requires an Operand field, but '{}.{name}' is {}",
                        op.name, field.ty
                    ));
                }
                if field.mode != ParameterMode::In {
                    return Err(format!(
                        "cannot constrain output parameter '{}.{name}' to Int32",
                        op.name
                    ));
                }
                parameter.ty = Type::InlineInt32;
                field.ty = "i32".to_string();
            }
            let name = specialization_name(specialization);
            if self.ops.iter().any(|op| op.name == name) {
                return Err(format!("duplicate specialization name '{name}'"));
            }
            op.name = name.clone();
            handler.name = name;
            validate_op(&mut op)?;
            self.ops.push(op);
            self.ast.declarations.push(Declaration::Handler(handler));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frontend::parser::parse_program;
    use crate::types::BlockTemperature;

    #[test]
    fn specializes_handler_and_layout_together() {
        let source = r#"
handler Add(dst: out Operand, lhs: in Operand, rhs: in Operand) @cold { dispatch_next; }
handler JumpLessThan(lhs: in Operand, rhs: in Operand, target: Label) @terminator { dispatch_next; }
specialize Add(rhs: Int32);
specialize JumpLessThan(rhs: Int32);
"#;
        let mut program = parse_program("test.flap", source).unwrap();
        program.expand_specializations().unwrap();
        let Declaration::Handler(handler) = &program.ast.declarations[2] else {
            panic!("expected specialized handler");
        };
        assert_eq!(handler.name, "AddRhsInt32");
        assert_eq!(handler.temperature, BlockTemperature::Cold);
        assert_eq!(handler.parameters[0].ty, Type::Operand);
        assert_eq!(handler.parameters[1].ty, Type::Operand);
        assert_eq!(handler.parameters[2].ty, Type::InlineInt32);

        let add = &program.ops[2];
        assert_eq!(add.name, handler.name);
        assert_eq!(
            add.fields
                .iter()
                .map(|field| (field.name.as_str(), field.ty.as_str()))
                .collect::<Vec<_>>(),
            [("m_dst", "Operand"), ("m_lhs", "Operand"), ("m_rhs", "i32")]
        );
        let jump = &program.ops[3];
        assert_eq!(jump.name, "JumpLessThanRhsInt32");
        assert!(jump.is_terminator);
        assert_eq!(jump.fields[2].offset, 6);
    }

    #[test]
    fn rejects_invalid_specializations() {
        for (declaration, message) in [
            (
                "specialize Missing(rhs: Int32);",
                "specialization references unknown bytecode 'Missing'",
            ),
            (
                "specialize Add(lhs: Int32);",
                "specialization parameter 'Add.lhs' does not name a bytecode field",
            ),
            (
                "specialize Add(rhs: Int32, rhs: Int32);",
                "specialization repeats parameter 'Add.rhs'",
            ),
            (
                "specialize Add(rhs: Int32) as Add;",
                "duplicate specialization name 'Add'",
            ),
            (
                "specialize Add(rhs: Int32);\nspecialize Add(rhs: Int32);",
                "duplicate specialization name 'AddRhsInt32'",
            ),
        ] {
            let source = format!("handler Add(rhs: Operand) {{ dispatch_next; }}\n{declaration}");
            let mut program = parse_program("test.flap", &source).unwrap();
            assert_eq!(program.expand_specializations().unwrap_err(), message);
        }
    }
}
