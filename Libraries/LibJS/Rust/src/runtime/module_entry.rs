/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::Utf16FlyString;

pub use crate::ast::ExportEntryKind;

// https://tc39.es/ecma262/#table-importentry-record-fields
pub struct ImportEntry {
    pub import_name: Option<Utf16FlyString>, // [[ImportName]]: stored string if Optional is not empty, NAMESPACE-OBJECT otherwise
    pub local_name: Utf16FlyString,          // [[LocalName]]
    pub module_request_index: usize,         // [[ModuleRequest]]
}

impl ImportEntry {
    pub fn is_namespace(&self) -> bool {
        self.import_name.is_none()
    }
}

// ExportEntry Record, https://tc39.es/ecma262/#table-exportentry-records
// NB: ExportEntryKind::EmptyNamedExport is a special kind for export {} from "module", which should import the module
//     without getting any of the exports, without giving it a fake export name that may be a duplicate.
pub struct ExportEntry {
    pub kind: ExportEntryKind,
    pub export_name: Option<Utf16FlyString>,          // [[ExportName]]
    pub local_or_import_name: Option<Utf16FlyString>, // Either [[ImportName]] or [[LocalName]]
    pub module_request_index: Option<usize>,          // [[ModuleRequest]]
}

impl ExportEntry {
    pub fn module_request_index(&self) -> usize {
        self.module_request_index
            .expect("an export entry from another module has a module request")
    }
}
