/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::ops::{Deref, DerefMut};
use std::collections::HashMap;

use ak::{Utf16FlyString, Utf16String};
use libgc_api::Trace;
use libsnapshot_rust::{Loader, Refusal, Snapshot, SnapshotField, Wire, Writer};

use crate::ast;
use crate::layout::cell::Gc;
use crate::runtime::module::Module;
use crate::snapshot::RealmWriter;
use crate::utf16::to_utf16_fly_string;

// https://tc39.es/ecma262/#importattribute-record
#[derive(Clone, PartialEq, Eq, Hash, Trace, Snapshot)]
pub struct ImportAttribute {
    #[snapshot("[[Key]]")]
    pub key: Utf16String,
    #[snapshot("[[Value]]")]
    pub value: Utf16String,
}

impl ImportAttribute {
    pub fn new(key: Utf16String, value: Utf16String) -> Self {
        Self { key, value }
    }
}

// https://tc39.es/ecma262/#loadedmodulerequest-record
#[derive(Default, Trace)]
pub struct LoadedModules(HashMap<ModuleRequest, Gc<Module>>);

impl Deref for LoadedModules {
    type Target = HashMap<ModuleRequest, Gc<Module>>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for LoadedModules {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

// https://tc39.es/ecma262/#modulerequest-record
// Both static and dynamic requests store attributes in key order, so structural equality implements ModuleRequestsEqual.
#[derive(Clone, PartialEq, Eq, Hash, Default, Trace, Snapshot)]
pub struct ModuleRequest {
    #[snapshot("[[Specifier]]")]
    pub module_specifier: Utf16FlyString, // [[Specifier]]
    #[snapshot("[[Attributes]]")]
    attributes: Vec<ImportAttribute>, // [[Attributes]]
}

impl ModuleRequest {
    /// No two requests have the same.
    pub(crate) fn sort_key(&self) -> Vec<Vec<u16>> {
        let attributes = self.attributes.iter().flat_map(|it| [&it.key, &it.value]);
        let texts = attributes.map(|text| text.to_utf16().into_owned());
        core::iter::once(self.module_specifier.to_utf16().into_owned())
            .chain(texts)
            .collect()
    }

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
        attributes.sort_by(|lhs, rhs| lhs.key.cmp(&rhs.key));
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

impl SnapshotField for LoadedModules {
    fn wire() -> Wire {
        Vec::<(ModuleRequest, Gc<Module>)>::wire()
    }

    fn write(&self, writer: &mut Writer<'_>) {
        let mut modules = RealmWriter::of(writer).defer_gc.cover(self.iter().collect::<Vec<_>>());
        // NB: The map has them in an order that is another one each time.
        modules.sort_by_cached_key(|(request, _)| request.sort_key());
        writer.write_unsigned(modules.len() as u64);
        for &(request, module) in modules.iter() {
            request.write(writer);
            module.write(writer);
        }
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        let modules = (0..loader.read_count()?).map(|_| SnapshotField::read(loader));
        modules.collect::<Result<_, _>>().map(Self)
    }
}
