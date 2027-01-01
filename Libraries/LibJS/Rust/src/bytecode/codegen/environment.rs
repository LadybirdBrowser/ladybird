/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Which environments the running code has, and what is known of the bindings in them.

use std::sync::Arc;
use std::sync::OnceLock;

use ak::{Generation, Utf16FlyString};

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
    stops_unresolved_lookups: bool,
    parent: Option<Arc<EnclosingEnvironmentScope>>,
}

impl EnclosingEnvironmentScope {
    pub fn for_module_environment(declarations: &ModuleDeclarations) -> Arc<Self> {
        let imports = declarations
            .import_entries
            .iter()
            .enumerate()
            .map(|(index, entry)| (entry.local_name.clone(), u32_from_usize(index)))
            .collect();
        Arc::new(Self {
            layout: OnceLock::from(declarations.environment_layout.clone()),
            imports,
            stops_unresolved_lookups: false,
            parent: None,
        })
    }

    /// Where the bindings of the environment are, or None if it starts out without any.
    #[cfg(not(test))]
    pub fn layout(&self) -> Option<&Arc<EnvironmentLayout>> {
        self.layout.get().expect("the code of the scope is complete").as_ref()
    }

    #[cfg(not(test))]
    pub fn parent(&self) -> Option<&Self> {
        self.parent.as_deref()
    }
}

#[derive(Clone, Copy)]
pub enum BindingLocation {
    Mutable(EnvironmentCoordinate),
    Immutable(EnvironmentCoordinate),
    Import(u32),
}

impl BindingLocation {
    /// Bindings whose location does not fit are looked up by name.
    fn fits_in_instruction(&self) -> bool {
        match self {
            Self::Mutable(coordinate) | Self::Immutable(coordinate) => coordinate.fits_in_instruction(),
            Self::Import(_) => true,
        }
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
    stops_unresolved_lookups: bool,
) -> ScopeLookup {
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
    /// Whether `with` or a direct eval can add bindings that the layout does not have.
    stops_unresolved_lookups: bool,
    /// One bit per binding that the code itself stores to, without the last ones that it does not store to.
    stored_bindings: Vec<u64>,
    /// The same for the bindings that it may store to more than once in the same environment.
    assigned_bindings: Vec<u64>,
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
            self.push_variable_environment(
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
        let scope = self.push_environment_coordinate_scope(register, site);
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
            self.put(op::CreateVariableEnvironment { dst, layout });
        }
        self.push_variable_environment(dst, site);
    }

    pub(super) fn push_object_environment(&mut self, environment: Operand) {
        let scope = self.push_environment_coordinate_scope(environment, EnvironmentSite::None);
        scope.stops_unresolved_lookups = true;
    }

    fn push_variable_environment(&mut self, environment: Operand, site: EnvironmentSite) {
        let stops_unresolved_lookups = self.contains_direct_call_to_eval_in_non_strict_mode;
        let scope = self.push_environment_coordinate_scope(environment, site);
        scope.stops_unresolved_lookups = stops_unresolved_lookups;
        self.variable_environment_coordinate_scope_index =
            Some(self.context.environment_coordinate_scope_stack.len() - 1);
    }

    fn push_environment_coordinate_scope(
        &mut self,
        environment: Operand,
        site: EnvironmentSite,
    ) -> &mut EnvironmentCoordinateScope {
        self.context.environment_generation.advance();
        self.context
            .environment_coordinate_scope_stack
            .push_mut(EnvironmentCoordinateScope {
                environment,
                layout: EnvironmentLayout::default(),
                site,
                stops_unresolved_lookups: false,
                stored_bindings: Vec::new(),
                assigned_bindings: Vec::new(),
                captured_scope: None,
            })
    }

    pub(super) fn capture_environment_coordinate_scopes(&mut self) -> Option<Arc<EnclosingEnvironmentScope>> {
        let scopes = &mut self.context.environment_coordinate_scope_stack;
        let (mut parent, first_uncaptured) = match scopes.iter().rposition(|scope| scope.captured_scope.is_some()) {
            Some(index) => (scopes[index].captured_scope.clone(), index + 1),
            None => (self.enclosing_environment_scope.clone(), 0),
        };
        for scope in &mut scopes[first_uncaptured..] {
            let captured_scope = Arc::new(EnclosingEnvironmentScope {
                layout: OnceLock::new(),
                imports: HashMap::default(),
                stops_unresolved_lookups: scope.stops_unresolved_lookups,
                parent,
            });
            scope.captured_scope = Some(captured_scope.clone());
            parent = Some(captured_scope);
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
        self.context.environment_generation.advance();
        let mut scope = self.context.environment_coordinate_scope_stack.pop().unwrap();
        scope.layout.track_assignments(&scope.assigned_bindings);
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
        let variable = self.variable_environment_coordinate_scope_index.unwrap();
        // A separate variable record is immediately inside the parameter record.
        // Without one, the parameter is in the function record.
        let parameter = variable.saturating_sub(1);
        // The copy runs at body entry, outside any blocks around the var declaration.
        let coordinate = self.coordinate_in_scope(identifier, parameter, inner_depth);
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
                environment: self.context.environment_coordinate_scope_stack[parameter].environment,
                identifier,
            });
        } else {
            super::bindings::emit_get_binding_at(self, dst, identifier, None, true);
        }
    }

    /// Writes to a `var` of the function, from code that runs outside the innermost `inner_depth` environments.
    pub(super) fn emit_set_variable(&mut self, identifier: IdentifierTableIndex, src: Operand, inner_depth: u32) {
        let variable = self.variable_environment_coordinate_scope_index.unwrap();
        let coordinate = self.coordinate_in_scope(identifier, variable, inner_depth);
        if coordinate.fits_in_instruction() {
            self.note_binding_name(identifier);
            self.note_binding_store(EnvironmentCoordinate {
                hops: coordinate.hops + inner_depth,
                index: coordinate.index,
            });
            self.put(op::SetInitializedBinding { cache: coordinate, src });
        } else if coordinate.hops == 0 {
            let cache = self.next_environment_coordinate_cache();
            self.put(op::DynamicSetLexicalBinding { identifier, src, cache });
        } else {
            // NB: An environment in between can have a binding of the same name.
            self.put(op::SetResolvedBinding {
                environment: self.context.environment_coordinate_scope_stack[variable].environment,
                identifier,
                src,
            });
        }
    }

    /// Notes that an instruction about to come up stores to the binding at `coordinate` from the current environment, for
    /// `EnvironmentLayout::binding_may_be_assigned()`.
    ///
    /// Outside of loops, an instruction runs at most once for each environment that its own code creates, while any
    /// other code can run many times for the same environment.
    pub(super) fn note_binding_store(&mut self, coordinate: EnvironmentCoordinate) {
        fn insert(bindings: &mut Vec<u64>, index: usize) -> bool {
            if index / 64 >= bindings.len() {
                bindings.resize(index / 64 + 1, 0);
            }
            let bit = 1 << (index % 64);
            let is_new = bindings[index / 64] & bit == 0;
            bindings[index / 64] |= bit;
            is_new
        }

        let (hops, index) = (coordinate.hops as usize, coordinate.index as usize);
        let is_in_loop = self.context.stream.loop_depth != 0;
        let scopes = &mut self.context.environment_coordinate_scope_stack;
        if let Some(scope) = scopes.len().checked_sub(hops + 1) {
            let scope = &mut scopes[scope];
            if !insert(&mut scope.stored_bindings, index) || is_in_loop {
                insert(&mut scope.assigned_bindings, index);
            }
            return;
        }
        let mut outer_scope = self.enclosing_environment_scope.as_deref();
        for _ in 0..hops - scopes.len() {
            outer_scope = outer_scope.and_then(|scope| scope.parent.as_deref());
        }
        let layout = outer_scope
            .and_then(|scope| scope.layout.get()?.clone())
            .expect("the environment at a coordinate has the binding");
        self.context.outer_binding_stores.push((layout, coordinate.index));
    }

    /// Where a captured binding of the environment at `scope` is for code outside the innermost `inner_depth` ones.
    fn coordinate_in_scope(
        &mut self,
        identifier: IdentifierTableIndex,
        scope: usize,
        inner_depth: u32,
    ) -> EnvironmentCoordinate {
        let name = self.context.names.identifier_fly_string(self.tree, identifier);
        let scopes = &self.context.environment_coordinate_scope_stack;
        let index = scopes[scope]
            .layout
            .names
            .get_index_of(&name)
            .expect("a captured binding has a slot");
        EnvironmentCoordinate {
            hops: u32_from_usize(scopes.len() - 1 - scope) - inner_depth,
            index: u32_from_usize(index),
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
        self.context.environment_generation.advance();
        let scope = &mut self.context.environment_coordinate_scope_stack[scope];
        scope.layout.add_binding(name, flags);
    }

    fn find_binding_location(&self, name: &Utf16FlyString) -> Option<BindingLocation> {
        let mut hops = 0;
        for scope in self.context.environment_coordinate_scope_stack.iter().rev() {
            match look_up_in_scope(name, hops, Some(&scope.layout), scope.stops_unresolved_lookups) {
                ScopeLookup::Found(location) => return Some(location),
                ScopeLookup::NotFound => hops += 1,
                ScopeLookup::Unresolvable => return None,
            }
        }
        let mut enclosing_scope = self.enclosing_environment_scope.as_deref();
        while let Some(scope) = enclosing_scope {
            let layout = scope.layout.get().expect("the code around a function ended before it");
            match look_up_in_scope(name, hops, layout.as_deref(), scope.stops_unresolved_lookups) {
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
        match self.binding_location_for_identifier(identifier)? {
            BindingLocation::Mutable(coordinate) | BindingLocation::Immutable(coordinate) => Some(coordinate),
            BindingLocation::Import(_) => None,
        }
    }

    /// The location to use in an instruction, or None if it has to look the binding up by name.
    #[inline(always)]
    pub(super) fn binding_location_for_identifier(
        &mut self,
        identifier: IdentifierTableIndex,
    ) -> Option<BindingLocation> {
        self.known_binding_location(identifier)
            .filter(BindingLocation::fits_in_instruction)
    }

    /// Whether the binding is known, even if its location does not fit in an instruction.
    pub(super) fn knows_binding_of_identifier(&mut self, identifier: IdentifierTableIndex) -> bool {
        self.known_binding_location(identifier).is_some()
    }

    #[inline(always)]
    fn known_binding_location(&mut self, identifier: IdentifierTableIndex) -> Option<BindingLocation> {
        let generation = self.context.environment_generation.current();
        if let Some((memo_generation, location)) = self.context.binding_locations.get(identifier.0 as usize)
            && *memo_generation == generation
        {
            return *location;
        }
        self.look_up_binding_location(identifier)
    }

    fn look_up_binding_location(&mut self, identifier: IdentifierTableIndex) -> Option<BindingLocation> {
        let name = &self.context.names.identifier_fly_string(self.tree, identifier);
        let location = self.find_binding_location(name);
        let index = identifier.0 as usize;
        let generation = self.context.environment_generation.current();
        let memo = &mut self.context.binding_locations;
        if index >= memo.len() {
            memo.resize(index + 1, (Generation::NEVER, None));
        }
        memo[index] = (generation, location);
        location
    }
}
