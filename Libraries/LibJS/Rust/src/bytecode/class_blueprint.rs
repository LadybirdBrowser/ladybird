/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The classes an executable declares.

use ak::Utf16FlyString;

use crate::utf16::to_utf16_fly_string;
use libgc_api::Trace;
use libjs_abi::ClassElementKind;

use crate::bytecode::executable_data::{PendingClassBlueprint, PendingClassElement, PendingLiteralValue};
use crate::gc::defer_gc::DeferGc;
use crate::interpreter::vm::Vm;
use crate::layout::value::Value;
use crate::runtime::primitive_string::PrimitiveString;

#[derive(Clone, Trace)]
pub struct ClassElementDescriptor {
    #[gc(untraced)]
    pub kind: ClassElementKind,
    pub is_static: bool,
    pub is_private: bool,
    pub identifier: Option<Utf16FlyString>,
    pub shared_function_data_index: Option<u32>,
    pub literal_value: Option<Value>,
}

#[derive(Trace)]
pub struct ClassBlueprint {
    pub constructor_shared_function_data_index: u32,
    pub has_name: bool,
    pub name: Utf16FlyString,
    pub elements: Vec<ClassElementDescriptor>,
}

impl ClassBlueprint {
    /// Creates the blueprint of a class the frontend compiled.
    pub fn create(vm: &Vm, blueprint: &PendingClassBlueprint, _defer_gc: &DeferGc<'_>) -> ClassBlueprint {
        let name = match &blueprint.name {
            Some(name) if !name.is_empty() => to_utf16_fly_string(name),
            _ => Utf16FlyString::default(),
        };
        let elements = blueprint
            .elements
            .iter()
            .map(|element| Self::create_element(vm, element))
            .collect();
        ClassBlueprint {
            constructor_shared_function_data_index: blueprint.constructor_sfd_index,
            has_name: blueprint.has_name,
            name,
            elements,
        }
    }

    fn create_element(vm: &Vm, element: &PendingClassElement) -> ClassElementDescriptor {
        let identifier = element.identifier.as_ref().map(to_utf16_fly_string);
        let literal_value = element.literal_value.as_ref().map(|value| match value {
            PendingLiteralValue::Number(number) => Value::from_f64(*number),
            PendingLiteralValue::Boolean(true) => Value::TRUE,
            PendingLiteralValue::Boolean(false) => Value::FALSE,
            PendingLiteralValue::Null => Value::NULL,
            PendingLiteralValue::String(string) => Value::from_string(PrimitiveString::create(vm, string.clone())),
        });
        ClassElementDescriptor {
            kind: element.kind,
            is_static: element.is_static,
            is_private: element.is_private,
            identifier,
            shared_function_data_index: element.shared_function_data_index,
            literal_value,
        }
    }
}
