/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Which environments the running code has, and what is known of the bindings in them.

use std::sync::Arc;
use std::sync::OnceLock;

use ak::Utf16FlyString;

use crate::bytecode::executable_data::EnvironmentLayout;
use crate::bytecode::instruction::typed as op;
use crate::bytecode::operand::*;
use crate::compile::ModuleDeclarations;
use crate::fast_hash::HashMap;
use crate::layout::environment::{BINDING_FLAG_INITIALIZED_TO_UNDEFINED, BINDING_FLAG_MUTABLE, BINDING_FLAG_STRICT};
use crate::u32_from_usize;

use super::context::Generator;

/// What the functions in an environment close over of it.
pub struct EnclosingEnvironmentScope {
    /// All bindings that the environment ends up with, once the code that creates them ends.
    layout: OnceLock<Option<Arc<EnvironmentLayout>>>,
    imports: HashMap<ak::Utf16FlyString, u32>,
    kind: EnvironmentCoordinateScopeKind,
    stops_unresolved_lookups: bool,
    parent: Option<Arc<EnclosingEnvironmentScope>>,
}

impl EnclosingEnvironmentScope {
    pub fn for_module_environment(declarations: &ModuleDeclarations) -> Arc<Self> {
        // Mirror InitializeEnvironment. Module linking creates the var bindings first,
        // followed by the lexical declarations. Imports have their own index space.
        let mut layout = EnvironmentLayout::default();
        let count = declarations.var_names.len() + declarations.lexical_bindings.len();
        layout.names.reserve(count);
        layout.flags.reserve(count);
        for name in &declarations.var_names {
            layout.add_binding(
                name.clone(),
                BINDING_FLAG_MUTABLE | BINDING_FLAG_INITIALIZED_TO_UNDEFINED,
            );
        }
        for binding in &declarations.lexical_bindings {
            let flags = if binding.is_constant {
                BINDING_FLAG_STRICT
            } else {
                BINDING_FLAG_MUTABLE
            };
            layout.add_binding(binding.name.clone(), flags);
        }
        let imports = declarations
            .import_entries
            .iter()
            .enumerate()
            .map(|(index, entry)| (entry.local_name.clone(), u32_from_usize(index)))
            .collect();
        Arc::new(Self {
            layout: OnceLock::from(Some(Arc::new(layout))),
            imports,
            kind: EnvironmentCoordinateScopeKind::Static,
            stops_unresolved_lookups: false,
            parent: None,
        })
    }
}

impl EnvironmentLayout {
    fn add_binding(&mut self, name: Utf16FlyString, flags: u8) {
        assert!(self.names.insert(name));
        self.flags.push(flags);
    }
}

#[derive(Clone, Copy)]
pub enum BindingLocation {
    Mutable(EnvironmentCoordinate),
    Immutable(EnvironmentCoordinate),
    Import(u32),
}

/// Where instructions find a binding at `location`: by name, unless they can hold its coordinate.
pub(super) fn location_for_instructions(location: Option<BindingLocation>) -> Option<BindingLocation> {
    match location {
        Some(BindingLocation::Mutable(coordinate) | BindingLocation::Immutable(coordinate))
            if !coordinate.fits_in_instruction() =>
        {
            None
        }
        location => location,
    }
}

/// The kinds of bindings that lexical declarations create, as the flags of those bindings.
#[repr(u8)]
pub(super) enum LexicalBindingKind {
    Mutable = BINDING_FLAG_MUTABLE,
    Immutable = 0,
    StrictImmutable = BINDING_FLAG_STRICT,
}

enum ScopeLookup {
    Found(BindingLocation),
    NotFound,
    Unresolvable,
}

fn look_up_in_scope(
    name: &ak::Utf16FlyString,
    hops: u32,
    layout: Option<&EnvironmentLayout>,
    kind: EnvironmentCoordinateScopeKind,
    stops_unresolved_lookups: bool,
) -> ScopeLookup {
    // Coordinates are only safe through fully-known declarative scopes. If
    // any dynamic scope is crossed, preserve the runtime lookup semantics.
    if kind == EnvironmentCoordinateScopeKind::Dynamic {
        return ScopeLookup::Unresolvable;
    }
    if let Some(layout) = layout
        && let Some(index) = layout.names.get_index_of(name)
    {
        let coordinate = EnvironmentCoordinate {
            hops,
            index: u32_from_usize(index),
        };
        return ScopeLookup::Found(if layout.flags[index] & BINDING_FLAG_MUTABLE != 0 {
            BindingLocation::Mutable(coordinate)
        } else {
            BindingLocation::Immutable(coordinate)
        });
    }
    if stops_unresolved_lookups {
        return ScopeLookup::Unresolvable;
    }
    ScopeLookup::NotFound
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum EnvironmentCoordinateScopeKind {
    // A declarative environment whose bindings are described by a layout we emit,
    // or by module linking in an order we mirror. The binding indexes are
    // therefore known while generating the instruction stream and can be
    // embedded in EnvironmentCoordinate operands.
    Static,
    // An object environment, such as `with`, can intercept any name. Once one
    // is between the current point and a binding, resolution must stay dynamic.
    Dynamic,
}

/// Where to publish the completed layout. An unreachable block still gets
/// coordinates during compilation, even though no instruction creates it.
#[derive(Clone, Copy)]
enum EnvironmentSite {
    Function,
    Instruction(u32),
    None,
}

pub(super) struct EnvironmentCoordinateScope {
    environment: Operand,
    layout: EnvironmentLayout,
    site: EnvironmentSite,
    kind: EnvironmentCoordinateScopeKind,
    stops_unresolved_lookups: bool,
    /// What gets the bindings once they are all known, if anything closes over the scope.
    captured_scope: Option<Arc<EnclosingEnvironmentScope>>,
}

impl Generator<'_> {
    pub(super) fn current_lexical_environment(&self) -> Operand {
        self.context
            .environment_coordinate_scope_stack
            .last()
            .map(|scope| scope.environment)
            .unwrap_or_else(|| Operand::register(Register::SAVED_LEXICAL_ENVIRONMENT))
    }

    pub(super) fn capture_saved_lexical_environment_with_coordinates(&mut self, has_function_environment: bool) {
        if has_function_environment {
            self.push_static_variable_environment(
                Operand::register(Register::SAVED_LEXICAL_ENVIRONMENT),
                EnvironmentSite::Function,
            );
        }
    }

    /// Makes `environment` the running one again, on the way out of an environment or at the start of a handler, where
    /// exception unwinding left the running environment as it was. Code that never changes it has nothing to restore.
    #[inline(always)]
    pub(super) fn restore_lexical_environment(&mut self, environment: Operand) {
        if self.creates_environment {
            self.put(op::SetLexicalEnvironment { environment });
        }
    }

    pub(super) fn push_new_lexical_environment(&mut self) {
        let register = self.held_register();
        self.create_lexical_environment(register, false);
    }

    fn reserve_environment_layout(&mut self) -> EnvironmentSite {
        if self.is_stream_dead() {
            return EnvironmentSite::None;
        }
        let site = u32_from_usize(self.context.environment_layouts.len());
        self.context.environment_layouts.push(None);
        EnvironmentSite::Instruction(site)
    }

    pub(super) fn create_lexical_environment(&mut self, register: Operand, is_catch_environment: bool) {
        assert!(
            self.creates_environment,
            "scope analysis missed an environment of this code"
        );
        let parent = self.current_lexical_environment();
        let site = self.reserve_environment_layout();
        if let EnvironmentSite::Instruction(layout) = site {
            self.put(op::CreateLexicalEnvironment {
                dst: register,
                parent,
                layout,
            });
        }
        let scope = self.push_environment_coordinate_scope(register, EnvironmentCoordinateScopeKind::Static, site);
        scope.layout.is_catch_environment = is_catch_environment;
    }

    /// CreatePerIterationEnvironment makes a fresh record with exactly the same bindings.
    pub(super) fn recreate_lexical_environment(&mut self, dst: Operand, parent: Operand) {
        if let EnvironmentSite::Instruction(layout) =
            self.context.environment_coordinate_scope_stack.last().unwrap().site
        {
            self.put(op::CreateLexicalEnvironment { dst, parent, layout });
        }
    }

    pub(super) fn create_variable_environment(&mut self, dst: Operand) {
        let site = self.reserve_environment_layout();
        if let EnvironmentSite::Instruction(layout) = site {
            self.put(op::CreateVariableEnvironment { layout });
            self.put(op::GetLexicalEnvironment { dst });
        }
        self.push_static_variable_environment(dst, site);
    }

    pub(super) fn push_dynamic_lexical_environment(&mut self, environment: Operand) {
        self.push_environment_coordinate_scope(
            environment,
            EnvironmentCoordinateScopeKind::Dynamic,
            EnvironmentSite::None,
        );
    }

    fn push_static_variable_environment(&mut self, environment: Operand, site: EnvironmentSite) {
        let stops_unresolved_lookups = self.contains_direct_call_to_eval_in_non_strict_mode;
        let scope = self.push_environment_coordinate_scope(environment, EnvironmentCoordinateScopeKind::Static, site);
        scope.stops_unresolved_lookups = stops_unresolved_lookups;
        self.variable_environment_coordinate_scope_index =
            Some(self.context.environment_coordinate_scope_stack.len() - 1);
    }

    fn push_environment_coordinate_scope(
        &mut self,
        environment: Operand,
        kind: EnvironmentCoordinateScopeKind,
        site: EnvironmentSite,
    ) -> &mut EnvironmentCoordinateScope {
        self.context.environment_generation = self.context.environment_generation.wrapping_add(1);
        self.context
            .environment_coordinate_scope_stack
            .push_mut(EnvironmentCoordinateScope {
                environment,
                layout: EnvironmentLayout::default(),
                site,
                kind,
                stops_unresolved_lookups: false,
                captured_scope: None,
            })
    }

    pub(super) fn capture_environment_coordinate_scopes(&mut self) -> Option<Arc<EnclosingEnvironmentScope>> {
        let mut parent = self.enclosing_environment_scope.clone();
        for scope in &mut self.context.environment_coordinate_scope_stack {
            let captured_scope = scope.captured_scope.get_or_insert_with(|| {
                Arc::new(EnclosingEnvironmentScope {
                    layout: OnceLock::new(),
                    imports: HashMap::default(),
                    kind: scope.kind,
                    stops_unresolved_lookups: scope.stops_unresolved_lookups,
                    parent: parent.take(),
                })
            });
            parent = Some(captured_scope.clone());
        }
        parent
    }

    /// Nothing gets declared in the scopes around the end of the code, and what closes over them can have their bindings.
    pub(super) fn end_environment_coordinate_scopes(&mut self) {
        while !self.context.environment_coordinate_scope_stack.is_empty() {
            self.pop_lexical_environment();
        }
    }

    pub(super) fn pop_lexical_environment(&mut self) {
        self.context.environment_generation = self.context.environment_generation.wrapping_add(1);
        let scope = self.context.environment_coordinate_scope_stack.pop().unwrap();
        let layout =
            (scope.layout.is_catch_environment || !scope.layout.names.is_empty()).then(|| Arc::new(scope.layout));
        if let Some(captured) = scope.captured_scope {
            captured.layout.set(layout.clone()).expect("a scope ends once");
        }
        match scope.site {
            EnvironmentSite::Function => self.context.function_environment_layout = layout,
            EnvironmentSite::Instruction(index) => self.context.environment_layouts[index as usize] = layout,
            EnvironmentSite::None => {}
        }
    }

    /// FunctionDeclarationInstantiation step 30 reads the parameter before initializing
    /// the var of the same name. The new record already has a slot for that var, so a
    /// lookup by name must start in the parameter record itself.
    pub(super) fn emit_get_parameter(&mut self, dst: Operand, identifier: IdentifierTableIndex, inner_depth: u32) {
        let name = self.context.names.identifier_fly_string(self.tree, identifier);
        let variable = self.variable_environment_coordinate_scope_index.unwrap();
        let scopes = &self.context.environment_coordinate_scope_stack;
        // A separate variable record is immediately inside the parameter record.
        // Without one, the parameter is in the function record.
        let parameter = variable.saturating_sub(1);
        let scope = &scopes[parameter];
        let index = scope
            .layout
            .names
            .get_index_of(&name)
            .expect("a captured parameter has a slot");
        // The copy runs at body entry, outside any blocks around the var declaration.
        let hops = u32_from_usize(scopes.len() - 1 - parameter) - inner_depth;
        let coordinate = EnvironmentCoordinate {
            hops,
            index: u32_from_usize(index),
        };
        if coordinate.fits_in_instruction() {
            super::bindings::emit_get_binding_at(
                self,
                dst,
                identifier,
                Some(BindingLocation::Mutable(coordinate)),
                true,
            );
        } else if variable != parameter {
            self.put(op::GetResolvedBinding {
                dst,
                environment: scope.environment,
                identifier,
            });
        } else {
            super::bindings::emit_get_binding_at(self, dst, identifier, None, true);
        }
    }

    pub(super) fn create_lexical_binding(&mut self, identifier: IdentifierTableIndex, kind: LexicalBindingKind) {
        let scope = self.context.environment_coordinate_scope_stack.len() - 1;
        self.record_environment_binding(identifier, scope, kind as u8);
    }

    /// OPTIMIZATION: Combine CreateMutableBinding and InitializeBinding(undefined) with allocation.
    pub(super) fn create_variable_binding(&mut self, identifier: IdentifierTableIndex) {
        let scope = self.variable_environment_coordinate_scope_index.unwrap();
        self.record_environment_binding(
            identifier,
            scope,
            BINDING_FLAG_MUTABLE | BINDING_FLAG_INITIALIZED_TO_UNDEFINED,
        );
    }

    fn record_environment_binding(&mut self, identifier: IdentifierTableIndex, scope: usize, flags: u8) {
        let name = self.context.names.identifier_fly_string(self.tree, identifier);
        self.context.environment_generation = self.context.environment_generation.wrapping_add(1);
        let scope = &mut self.context.environment_coordinate_scope_stack[scope];
        debug_assert!(scope.kind == EnvironmentCoordinateScopeKind::Static);
        scope.layout.add_binding(name, flags);
    }

    fn binding_location_for_from_scope_index(
        &self,
        name: &Utf16FlyString,
        scope_index: Option<usize>,
    ) -> Option<BindingLocation> {
        let local_scopes = match scope_index {
            Some(scope_index) => &self.context.environment_coordinate_scope_stack[..=scope_index],
            None => &[],
        };
        let mut hops = 0;
        for scope in local_scopes.iter().rev() {
            match look_up_in_scope(
                name,
                hops,
                Some(&scope.layout),
                scope.kind,
                scope.stops_unresolved_lookups,
            ) {
                ScopeLookup::Found(location) => return Some(location),
                ScopeLookup::NotFound => hops += 1,
                ScopeLookup::Unresolvable => return None,
            }
        }
        let mut enclosing_scope = self.enclosing_environment_scope.as_deref();
        while let Some(scope) = enclosing_scope {
            let layout = scope.layout.get().expect("the code around a function ended before it");
            match look_up_in_scope(
                name,
                hops,
                layout.as_deref(),
                scope.kind,
                scope.stops_unresolved_lookups,
            ) {
                ScopeLookup::Found(location) => return Some(location),
                ScopeLookup::NotFound => hops += 1,
                ScopeLookup::Unresolvable => return None,
            }
            if let Some(import_index) = scope.imports.get(name) {
                return Some(BindingLocation::Import(*import_index));
            }
            enclosing_scope = scope.parent.as_deref();
        }
        None
    }

    pub(super) fn environment_coordinate_for_identifier(
        &mut self,
        identifier: IdentifierTableIndex,
    ) -> Option<EnvironmentCoordinate> {
        match location_for_instructions(self.binding_location_for_identifier(identifier))? {
            BindingLocation::Mutable(coordinate) | BindingLocation::Immutable(coordinate) => Some(coordinate),
            BindingLocation::Import(_) => None,
        }
    }

    #[inline(always)]
    pub(super) fn binding_location_for_identifier(
        &mut self,
        identifier: IdentifierTableIndex,
    ) -> Option<BindingLocation> {
        let generation = self.context.environment_generation;
        if let Some((memo_generation, location)) = self.context.binding_locations.get(identifier.0 as usize)
            && *memo_generation == generation
        {
            return *location;
        }
        self.look_up_binding_location(identifier)
    }

    fn look_up_binding_location(&mut self, identifier: IdentifierTableIndex) -> Option<BindingLocation> {
        let name = &self.context.names.identifier_fly_string(self.tree, identifier);
        let location = self.binding_location_for_from_scope_index(
            name,
            self.context.environment_coordinate_scope_stack.len().checked_sub(1),
        );
        let index = identifier.0 as usize;
        let generation = self.context.environment_generation;
        let memo = &mut self.context.binding_locations;
        if index >= memo.len() {
            memo.resize(index + 1, (generation.wrapping_sub(1), None));
        }
        memo[index] = (generation, location);
        location
    }

    pub(super) fn variable_binding_location_for_identifier(
        &mut self,
        identifier: IdentifierTableIndex,
    ) -> Option<BindingLocation> {
        let name = &self.context.names.identifier_fly_string(self.tree, identifier);
        self.binding_location_for_from_scope_index(name, Some(self.variable_environment_coordinate_scope_index?))
    }
}
