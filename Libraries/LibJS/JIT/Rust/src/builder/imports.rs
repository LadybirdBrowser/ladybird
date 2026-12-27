/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Imports, and exports of module namespace objects, built as IR.
//!
//! An executable belongs to one module, whose imports name the same bindings
//! for good once the module is linked, as do the exports of a namespace
//! object. Immutable bindings are constants once they are initialized. Others
//! are loaded from the environment of the module that declares them.

use super::GraphBuilder;
use crate::CompileFailure;
use crate::bytecode::Operand;
use crate::bytecode::PropertyKeyTableIndex;
use crate::code::Repr;
use crate::ir::NodeId;
use crate::ir::Op;
use crate::snapshot::ModuleBindingSnapshot;

impl GraphBuilder<'_, '_> {
    /// Builds `dst = GetImport`. Returns false, having built nothing, if the
    /// snapshot does not know the import, such as one whose binding was still
    /// uninitialized.
    pub(super) fn try_build_get_import(&mut self, dst: Operand, import_index: u32) -> Result<bool, CompileFailure> {
        let import = self.snapshot[self.function.executable.imports]
            .iter()
            .find(|(index, _)| *index == import_index)
            .map(|(_, binding)| *binding);
        let Some(binding) = import else {
            return Ok(false);
        };
        let value = self.module_binding(binding);
        self.write(dst, value)?;
        Ok(true)
    }

    /// Builds `dst = base.property` for a `base` that is a constant module
    /// namespace object. Returns false, having built nothing, if it is not,
    /// or the snapshot does not know the export.
    pub(super) fn try_build_get_namespace_export(
        &mut self,
        dst: Operand,
        base: Operand,
        property: PropertyKeyTableIndex,
    ) -> Result<bool, CompileFailure> {
        let exports = self.function.executable.namespace_exports;
        if exports.is_empty() {
            return Ok(false);
        }
        let base = self.read(base)?;
        let Some(namespace) = self.graph.constant_value(base) else {
            return Ok(false);
        };
        let export = self.snapshot[exports]
            .iter()
            .find(|(object, name, _)| *object == namespace && *name == property.0)
            .map(|(_, _, binding)| *binding);
        let Some(binding) = export else {
            return Ok(false);
        };
        let value = self.module_binding(binding);
        self.write(dst, value)?;
        Ok(true)
    }

    fn module_binding(&mut self, binding: ModuleBindingSnapshot) -> NodeId {
        match binding {
            ModuleBindingSnapshot::Constant(value) => self.global_constant(value),
            ModuleBindingSnapshot::Binding {
                environment,
                index,
                value,
            } => {
                self.embed(environment);
                // SAFETY: The code embeds the environment as a cell.
                let environment = self.typed_constant(unsafe { environment.address() }, Repr::Pointer);
                // This is the load of a binding at a static coordinate, not `LoadGlobalBinding`, so that the code of
                // the module that declares the binding, inlined here, is known to change it. The binding was
                // initialized, and bindings stay that way.
                let loaded = self.emit(Op::LoadEnvironmentBinding { index }, &[environment], Some(Repr::Tagged));
                self.speculate_binding_value(loaded, value).unwrap_or(loaded)
            }
        }
    }
}
