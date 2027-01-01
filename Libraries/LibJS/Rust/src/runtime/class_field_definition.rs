/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libgc_api::Trace;
use libsnapshot_rust::Snapshot;

use crate::layout::cell::Gc;
use crate::layout::function_object::EcmascriptFunctionObject;
use crate::layout::value::Value;
use crate::runtime::private_environment::PrivateName;
use crate::runtime::property_key::PropertyKey;

/// The name of a class element: Variant<PropertyKey, PrivateName>.
#[derive(Clone, Debug, PartialEq, Eq, Trace, Snapshot)]
pub enum ClassElementName {
    PropertyKey(PropertyKey),
    PrivateName(PrivateName),
}

impl ClassElementName {
    /// The key of the property that holds the element in an object, which is a symbol of its own for a private name.
    pub fn storage_key(&self) -> PropertyKey {
        match self {
            Self::PropertyKey(property_key) => property_key.clone(),
            Self::PrivateName(private_name) => private_name.property_key(),
        }
    }
}

/// [[Initializer]]: Variant<GC::Ref<ECMAScriptFunctionObject>, Value, Empty>.
#[derive(Clone, Copy, Debug, Trace, Snapshot)]
pub enum ClassFieldInitializer {
    Function(Gc<EcmascriptFunctionObject>),
    Value(Value),
    Empty,
}

// 6.2.10 The ClassFieldDefinition Record Specification Type, https://tc39.es/ecma262/#sec-classfielddefinition-record-specification-type
#[derive(Clone, Debug, Trace, Snapshot)]
pub struct ClassFieldDefinition {
    #[snapshot("[[Name]]")]
    pub name: ClassElementName, // [[Name]]
    #[snapshot("[[Initializer]]")]
    pub initializer: ClassFieldInitializer, // [[Initializer]]
}
