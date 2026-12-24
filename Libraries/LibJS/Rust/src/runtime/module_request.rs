/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::collections::HashMap;

use ak::{Utf16FlyString, Utf16String};
use libgc_api::Trace;

use crate::ast;
use crate::layout::cell::Gc;
use crate::runtime::module::Module;
use crate::utf16::{Utf16View, to_utf16_fly_string};

// https://tc39.es/ecma262/#importattribute-record
#[derive(Clone, PartialEq, Eq, Hash, Trace)]
pub struct ImportAttribute {
    pub key: Utf16String,
    pub value: Utf16String,
}

impl ImportAttribute {
    pub fn new(key: Utf16String, value: Utf16String) -> Self {
        Self { key, value }
    }
}

// https://tc39.es/ecma262/#loadedmodulerequest-record
pub type LoadedModules = HashMap<ModuleRequest, Gc<Module>>;

// https://tc39.es/ecma262/#modulerequest-record
// Both static and dynamic requests store attributes in key order, so structural equality implements ModuleRequestsEqual.
#[derive(Clone, PartialEq, Eq, Hash, Default, Trace)]
pub struct ModuleRequest {
    pub module_specifier: Utf16FlyString, // [[Specifier]]
    attributes: Vec<ImportAttribute>,     // [[Attributes]]
}

impl ModuleRequest {
    pub fn new(specifier: Utf16FlyString) -> Self {
        Self {
            module_specifier: specifier,
            attributes: Vec::new(),
        }
    }

    pub fn new_with_attributes(specifier: Utf16FlyString, mut attributes: Vec<ImportAttribute>) -> Self {
        // 16.2.2.4 Static Semantics: WithClauseToAttributes, https://tc39.es/ecma262/#sec-withclausetoattributes
        // 2. Sort attributes according to the lexicographic order of their [[Key]] field, treating the value of each such
        //    field as a sequence of UTF-16 code unit values.
        attributes.sort_by(|lhs, rhs| {
            let (lhs, rhs) = (Utf16View::of_string(&lhs.key), Utf16View::of_string(&rhs.key));
            if lhs.is_code_unit_less_than(rhs) {
                core::cmp::Ordering::Less
            } else if rhs.is_code_unit_less_than(lhs) {
                core::cmp::Ordering::Greater
            } else {
                core::cmp::Ordering::Equal
            }
        });
        Self {
            module_specifier: specifier,
            attributes,
        }
    }

    pub fn attributes(&self) -> &[ImportAttribute] {
        &self.attributes
    }

    /// The frontend stores requests with their attributes in WithClauseToAttributes order.
    pub(crate) fn from_frontend(request: &ast::ModuleRequest) -> Self {
        Self {
            module_specifier: to_utf16_fly_string(&request.module_specifier),
            attributes: request
                .attributes
                .iter()
                .map(|attribute| ImportAttribute::new(attribute.key.clone(), attribute.value.clone()))
                .collect(),
        }
    }
}
