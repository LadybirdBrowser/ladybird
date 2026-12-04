/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The slow paths that create, look up and change bindings, and their helpers.

use core::cell::Cell;

use ak::ScopeGuard;
use ak::Utf16FlyString;
use libjs_abi::{EnvironmentMode, register};

use super::strict_at;
use crate::bytecode::encoding::IdentifierTableIndex;
use crate::bytecode::executable::{Executable, PropertyLookupCacheEntryType};
use crate::bytecode::op;
use crate::bytecode::operand::UNCACHED_SITE;
use crate::bytecode::property_access::{Strict, get_cached_property_value};
use crate::interpreter::runtime_functions::{SlowPathControl, asm_try, handle_asm_exception};
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::execution_context::{ExecutionContext, ScriptOrModule};
use crate::layout::property_lookup_cache::GlobalVariableCache;
use crate::layout::value::Value;
use crate::runtime::abstract_operations::{
    call, function_with_frame_as_this_environment, get_this_environment, new_object_environment,
    new_private_environment, perform_import_call,
};
use crate::runtime::completion::{Must, ThrowCompletionOr};
use crate::runtime::declarative_environment::DeclarativeEnvironment;
use crate::runtime::environment::{Environment, InitializeBindingHint};
use crate::runtime::environment_coordinate::EnvironmentCoordinate;
use crate::runtime::environment_shape::{EnvironmentShape, EnvironmentShapeCache};
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::function_environment::FunctionEnvironment;
use crate::runtime::global_environment::GlobalEnvironment;
use crate::runtime::object::{
    CacheableGetPropertyMetadata, CacheableGetPropertyMetadataType, CacheableSetPropertyMetadata,
    CacheableSetPropertyMetadataType, PropertyLookupPhase, accessor_this_value,
};
use crate::runtime::primitive_string::PrimitiveString;
use crate::runtime::property_key::PropertyKey;
use crate::runtime::reference::{BaseType, Reference};
use crate::runtime::shape::ShapeKey;
use crate::runtime::source_text_module::SourceTextModule;
use crate::utf16::{Utf16Display, Utf16View, utf16_formatted};

/// The environment `coordinate` refers to from `environment`, if the interpreter may keep finding the binding there:
/// every environment on the way must be declarative and not open to eval adding bindings.
pub fn get_cacheable_environment(
    environment: Gc<Environment>,
    coordinate: EnvironmentCoordinate,
) -> Option<Gc<DeclarativeEnvironment>> {
    assert!(coordinate.is_valid());

    let mut environment = environment;
    for _ in 0..coordinate.hops {
        if !environment.is_declarative_environment() || environment.is_permanently_screwed_by_eval() {
            return None;
        }
        environment = environment.outer_environment()?;
    }
    if environment.is_declarative_environment() && !environment.is_permanently_screwed_by_eval() {
        return environment.downcast::<DeclarativeEnvironment>();
    }
    None
}

/// The environment a dynamic binding access found its binding in last time, if it still applies. A cache that no
/// longer applies is cleared, so the access resolves the binding again.
pub fn get_cached_environment(
    environment: Gc<Environment>,
    cache: &Cell<EnvironmentCoordinate>,
) -> Option<Gc<DeclarativeEnvironment>> {
    if !cache.get().is_valid() {
        return None;
    }

    if let Some(cached_environment) = get_cacheable_environment(environment, cache.get()) {
        return Some(cached_environment);
    }

    cache.set(EnvironmentCoordinate::invalid());
    None
}

/// Remembers where a binding was resolved from `environment`, given the coordinate of the Reference that
/// ResolveBinding produced, if any.
pub fn update_environment_coordinate_cache(
    environment: Gc<Environment>,
    reference_environment_coordinate: Option<EnvironmentCoordinate>,
    cache: &Cell<EnvironmentCoordinate>,
) {
    let Some(candidate) = reference_environment_coordinate else {
        return;
    };
    if get_cacheable_environment(environment, candidate).is_some() {
        cache.set(candidate);
    }
}

/// The environment a static coordinate refers to. The bytecode only carries static coordinates of declarative
/// environments.
pub fn environment_at_coordinate(
    environment: Gc<Environment>,
    coordinate: EnvironmentCoordinate,
) -> Gc<DeclarativeEnvironment> {
    assert!(coordinate.is_valid());

    let mut environment = environment;
    for _ in 0..coordinate.hops {
        environment = environment
            .outer_environment()
            .expect("a static coordinate stays within the environment chain");
    }
    environment
        .downcast::<DeclarativeEnvironment>()
        .expect("static coordinates refer to declarative environments")
}

/// What CreateLexicalEnvironment does besides storing the new environment as the running context's lexical
/// environment and in its destination.
pub fn create_lexical_environment(
    vm: &Vm,
    parent: Gc<Environment>,
    shape_cache: EnvironmentShapeCache,
    capacity: u32,
    is_catch_environment: bool,
) -> Gc<DeclarativeEnvironment> {
    // NB: NewDeclarativeEnvironment(parent), with room for the bindings the code creates.
    let environment = DeclarativeEnvironment::create_with_binding_capacity(vm, Some(parent), capacity as usize);
    environment.set_environment_shape_cache(shape_cache, capacity as usize);
    environment.ensure_capacity(capacity as usize);
    environment.set_is_catch_environment(is_catch_environment);
    environment
}

/// What CreateVariableEnvironment does besides storing the new environment as the running context's variable and
/// lexical environment. The shape cache is the active function's var environment shape, when `capacity` is the
/// number of var bindings that function declares.
pub fn create_variable_environment(
    vm: &Vm,
    lexical_environment: Gc<Environment>,
    shape_cache: Option<EnvironmentShapeCache>,
    capacity: u32,
) -> Gc<DeclarativeEnvironment> {
    // NB: NewDeclarativeEnvironment(lexicalEnvironment), with room for the bindings the code creates.
    let var_environment =
        DeclarativeEnvironment::create_with_binding_capacity(vm, Some(lexical_environment), capacity as usize);
    if let Some(shape_cache) = shape_cache {
        var_environment.set_environment_shape_cache(shape_cache, capacity as usize);
    }
    var_environment.ensure_capacity(capacity as usize);
    var_environment
}

fn running_execution_context_environment(vm: &Vm, mode: EnvironmentMode) -> Gc<Environment> {
    let context = vm
        .running_execution_context_if_any()
        .expect("bindings are created in an execution context");
    match mode {
        EnvironmentMode::Lexical => context.lexical_environment.get(),
        EnvironmentMode::Var => context.variable_environment(),
    }
    .expect("the running execution context has its environments")
}

/// The flags of the binding CreateVariable creates in a declarative environment: those of
/// CreateImmutableBinding(name, is_strict) or CreateMutableBinding(name, is_strict).
pub fn create_variable_binding_flags(is_immutable: bool, is_strict: bool) -> u8 {
    match (is_immutable, is_strict) {
        (true, true) => EnvironmentShape::BINDING_FLAG_STRICT,
        (true, false) => 0,
        (false, true) => EnvironmentShape::BINDING_FLAG_MUTABLE | EnvironmentShape::BINDING_FLAG_CAN_BE_DELETED,
        (false, false) => EnvironmentShape::BINDING_FLAG_MUTABLE,
    }
}

/// What CreateVariable does.
pub fn create_variable(
    vm: &Vm,
    name: &Utf16FlyString,
    mode: EnvironmentMode,
    is_global: bool,
    is_immutable: bool,
    is_strict: bool,
) -> ThrowCompletionOr<()> {
    // OPTIMIZATION: An environment that has its final shape from the start gets the bindings its shape has, in order,
    //               whose names it has no other bindings of.
    if !is_global
        && let Some(environment) = running_execution_context_environment(vm, mode).as_declarative_environment()
        && environment.create_next_binding_of_shape(name, create_variable_binding_flags(is_immutable, is_strict))
    {
        return Ok(());
    }

    if mode == EnvironmentMode::Lexical {
        assert!(!is_global);

        let lexical_environment = running_execution_context_environment(vm, EnvironmentMode::Lexical);

        // Note: This is papering over an issue where "FunctionDeclarationInstantiation" creates these bindings for us.
        //       Instead of crashing in there, we'll just raise an exception here.
        if lexical_environment.has_binding(vm, name, None)? {
            return vm.throw_completion_with_utf16_message(
                ErrorKind::InternalError,
                utf16_formatted("Lexical environment already has binding '{}'", &[name]),
            );
        }

        if is_immutable {
            return lexical_environment.create_immutable_binding(vm, name, is_strict);
        }
        return lexical_environment.create_mutable_binding(vm, name, is_strict);
    }

    if !is_global {
        let variable_environment = running_execution_context_environment(vm, EnvironmentMode::Var);
        if is_immutable {
            return variable_environment.create_immutable_binding(vm, name, is_strict);
        }
        return variable_environment.create_mutable_binding(vm, name, is_strict);
    }

    // NOTE: CreateVariable with m_is_global set to true is expected to only be used in GlobalDeclarationInstantiation currently, which only uses "false" for "can_be_deleted".
    //       The only area that sets "can_be_deleted" to true is EvalDeclarationInstantiation, which is currently fully implemented in the runtime and not in Bytecode.
    running_execution_context_environment(vm, EnvironmentMode::Var)
        .downcast::<GlobalEnvironment>()
        .expect("a global CreateVariable runs with the global environment as its variable environment")
        .create_global_var_binding(vm, name, false)
}

fn running_execution_context(vm: &Vm) -> &ExecutionContext {
    vm.running_execution_context_if_any()
        .expect("slow paths run in an execution context")
}

/// VM::current_executable(): the executable of the running frame.
fn current_executable(vm: &Vm) -> Gc<Executable> {
    let executable = running_execution_context(vm)
        .executable
        .get()
        .expect("a running frame has an executable");
    Executable::from_head(executable)
}

/// VM::get_identifier(), copied out of the executable's identifier table.
fn get_identifier(vm: &Vm, index: &IdentifierTableIndex) -> Utf16FlyString {
    current_executable(vm).get_identifier(index).clone()
}

fn environment_mode_of(raw_mode: u8) -> EnvironmentMode {
    match raw_mode {
        0 => EnvironmentMode::Lexical,
        1 => EnvironmentMode::Var,
        _ => unreachable!("{raw_mode} is not an EnvironmentMode"),
    }
}

/// Throws a new error and hands it to the interpreter.
fn throw_error(
    vm: &Vm,
    pc: u32,
    kind: ErrorKind,
    error_type: ErrorType,
    arguments: &[&dyn Utf16Display],
) -> SlowPathControl {
    match vm.throw_completion::<()>(kind, error_type, arguments) {
        Err(throw) => handle_asm_exception(vm, pc, throw.value()),
        Ok(()) => unreachable!("throw_completion always throws"),
    }
}

/// What a binding helper returns to continue after its instruction.
fn continue_after_instruction(pc: u32) -> SlowPathControl {
    SlowPathControl::continue_at(pc)
}

fn advance_or_continue(pc: u32, next_pc: SlowPathControl, instruction_length: u32) -> SlowPathControl {
    if next_pc != continue_after_instruction(pc) {
        return next_pc;
    }
    SlowPathControl::continue_at(pc + instruction_length)
}

/// An environment coordinate cache of the running executable. It is borrowed afresh at each use, since the binding
/// accesses in between can run arbitrary code.
struct EnvironmentCoordinateCacheSlot {
    executable: Gc<Executable>,
    index: u32,
}

impl EnvironmentCoordinateCacheSlot {
    fn of_running_executable(vm: &Vm, index: u32) -> Self {
        Self {
            executable: current_executable(vm),
            index,
        }
    }

    fn get(&self) -> &Cell<EnvironmentCoordinate> {
        self.executable.environment_coordinate_cache(self.index)
    }

    /// Remembers where a binding was resolved from `environment`, unless this is the slot that sites share.
    fn update(&self, environment: Gc<Environment>, coordinate: Option<EnvironmentCoordinate>) {
        if self.index != UNCACHED_SITE {
            update_environment_coordinate_cache(environment, coordinate, self.get());
        }
    }
}

/// The environment `hops` steps out from `environment`, which a static coordinate says is there.
fn environment_at_hops(environment: Gc<Environment>, hops: u32) -> Gc<Environment> {
    let mut environment = environment;
    for _ in 0..hops {
        environment = environment
            .outer_environment()
            .expect("a static coordinate stays within the environment chain");
    }
    environment
}

/// An environment a coordinate refers to, as the DeclarativeEnvironment it is.
fn as_declarative(environment: &Environment) -> &DeclarativeEnvironment {
    environment
        .as_declarative_environment()
        .expect("environment coordinates refer to declarative environments")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AsmBindingIsKnownToBeInitialized {
    No,
    Yes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BindingInitializationMode {
    Initialize,
    Set,
}

fn asm_get_binding(
    vm: &Vm,
    pc: u32,
    dst: &mut Value,
    cache: EnvironmentCoordinate,
    binding_is_known_to_be_initialized: AsmBindingIsKnownToBeInitialized,
) -> SlowPathControl {
    assert!(cache.is_valid());

    let environment = environment_at_hops(running_lexical_environment(vm), cache.hops);

    let value = if binding_is_known_to_be_initialized == AsmBindingIsKnownToBeInitialized::No {
        asm_try!(
            vm,
            pc,
            as_declarative(&environment).get_binding_value_direct(vm, cache.index as usize)
        )
    } else {
        as_declarative(&environment).get_initialized_binding_value_direct(cache.index as usize)
    };
    *dst = value;
    continue_after_instruction(pc)
}

fn asm_dynamic_get_binding(
    vm: &Vm,
    pc: u32,
    dst: &mut Value,
    identifier_index: &IdentifierTableIndex,
    strict: Strict,
    cache: &EnvironmentCoordinateCacheSlot,
    binding_is_known_to_be_initialized: AsmBindingIsKnownToBeInitialized,
) -> SlowPathControl {
    let current_environment = running_lexical_environment(vm);
    if let Some(cached_environment) = get_cached_environment(current_environment, cache.get()) {
        let index = cache.get().get().index as usize;
        let value = if binding_is_known_to_be_initialized == AsmBindingIsKnownToBeInitialized::No {
            asm_try!(vm, pc, cached_environment.get_binding_value_direct(vm, index))
        } else {
            cached_environment.get_initialized_binding_value_direct(index)
        };
        *dst = value;
        return continue_after_instruction(pc);
    }
    if let Some(value) = asm_try!(
        vm,
        pc,
        cached_dynamic_global_variable_value(vm, current_environment, identifier_index, strict, cache)
    ) {
        *dst = value;
        return continue_after_instruction(pc);
    }

    let reference = asm_try!(
        vm,
        pc,
        vm.resolve_binding(&get_identifier(vm, identifier_index), strict, None)
    );
    cache.update(current_environment, reference.environment_coordinate());
    update_dynamic_global_variable_cache(vm, current_environment, &reference, cache);

    *dst = asm_try!(vm, pc, reference.get_value(vm));
    continue_after_instruction(pc)
}

fn asm_dynamic_get_callee_and_this_from_environment(
    vm: &Vm,
    pc: u32,
    callee_dst: &mut Value,
    this_value_dst: &mut Value,
    identifier_index: &IdentifierTableIndex,
    strict: Strict,
    cache: &EnvironmentCoordinateCacheSlot,
) -> SlowPathControl {
    let current_environment = running_lexical_environment(vm);
    if let Some(cached_environment) = get_cached_environment(current_environment, cache.get()) {
        let callee = asm_try!(
            vm,
            pc,
            cached_environment.get_binding_value_direct(vm, cache.get().get().index as usize)
        );
        *callee_dst = callee;
        *this_value_dst = Value::UNDEFINED;
        return continue_after_instruction(pc);
    }
    // NB: The global environment has no WithBaseObject, so a global variable is called with an undefined this value.
    if let Some(callee) = asm_try!(
        vm,
        pc,
        cached_dynamic_global_variable_value(vm, current_environment, identifier_index, strict, cache)
    ) {
        *callee_dst = callee;
        *this_value_dst = Value::UNDEFINED;
        return continue_after_instruction(pc);
    }

    let reference = asm_try!(
        vm,
        pc,
        vm.resolve_binding(&get_identifier(vm, identifier_index), strict, None)
    );
    cache.update(current_environment, reference.environment_coordinate());
    update_dynamic_global_variable_cache(vm, current_environment, &reference, cache);

    let callee = asm_try!(vm, pc, reference.get_value(vm));

    let mut this_value = Value::UNDEFINED;
    if reference.is_property_reference() {
        this_value = reference.get_this_value();
    } else if reference.is_environment_reference()
        && let Some(base_object) = reference.base_environment().with_base_object()
    {
        this_value = Value::from_object(base_object);
    }

    *callee_dst = callee;
    *this_value_dst = this_value;
    continue_after_instruction(pc)
}

/// OPTIMIZATION: A dynamic binding access that found its binding in the global environment marks its environment
/// coordinate cache with an invalid coordinate whose index is the number of hops to the global environment. The
/// interpreter skips invalid coordinates, so the slow path then looks the variable up through a global variable cache
/// instead of resolving the binding through every environment on the way.
fn global_environment_hops(coordinate: EnvironmentCoordinate) -> Option<u32> {
    (coordinate.hops == EnvironmentCoordinate::INVALID_MARKER
        && coordinate.index != EnvironmentCoordinate::INVALID_MARKER)
        .then_some(coordinate.index)
}

/// Whether the global environment of the running realm is `hops` steps out from `environment` and none of the
/// environments on the way has a binding of `identifier`. Environments that are not declarative cannot be checked
/// without running code, so they rule the global environment out. A declarative environment only gets new bindings
/// after it was made through eval, which marks it permanently screwed by eval, so only those need a lookup.
fn is_global_environment_at_hops(
    vm: &Vm,
    environment: Gc<Environment>,
    hops: u32,
    identifier: &Utf16FlyString,
) -> bool {
    let mut environment = environment;
    for _ in 0..hops {
        let Some(declarative_environment) = environment.as_declarative_environment() else {
            return false;
        };
        if environment.is_permanently_screwed_by_eval()
            && declarative_environment.find_binding_and_index(identifier).is_some()
        {
            return false;
        }
        let Some(outer_environment) = environment.outer_environment() else {
            return false;
        };
        environment = outer_environment;
    }
    vm.current_realm()
        .is_some_and(|realm| environment == realm.global_environment().upcast::<Environment>())
}

/// The value of the global variable a dynamic binding access found in the global environment last time, if the
/// binding still resolves there. Otherwise this forgets that the access found a global variable, and returns nothing.
fn cached_dynamic_global_variable_value(
    vm: &Vm,
    current_environment: Gc<Environment>,
    identifier_index: &IdentifierTableIndex,
    strict: Strict,
    cache: &EnvironmentCoordinateCacheSlot,
) -> ThrowCompletionOr<Option<Value>> {
    let Some(hops) = global_environment_hops(cache.get().get()) else {
        return Ok(None);
    };
    let identifier = cache.executable.get_identifier(identifier_index);
    if is_global_environment_at_hops(vm, current_environment, hops, identifier) {
        let global_variable_cache = cache.executable.dynamic_global_variable_cache(cache.index);
        if let Some(value) = global_variable_value(vm, identifier_index, global_variable_cache, cache.index, strict)? {
            return Ok(Some(value));
        }
    }
    cache.get().set(EnvironmentCoordinate::invalid());
    Ok(None)
}

/// Remembers that a dynamic binding access found its binding in the global environment, if `reference` says so.
fn update_dynamic_global_variable_cache(
    vm: &Vm,
    current_environment: Gc<Environment>,
    reference: &Reference,
    cache: &EnvironmentCoordinateCacheSlot,
) {
    if cache.index == UNCACHED_SITE || cache.get().get().is_valid() || !reference.is_environment_reference() {
        return;
    }
    let base_environment = reference.base_environment();
    if !base_environment.is_global_environment() {
        return;
    }

    let identifier = reference.name().as_string();
    let mut hops = 0;
    let mut environment = current_environment;
    while environment != base_environment {
        let Some(outer_environment) = environment.outer_environment() else {
            return;
        };
        environment = outer_environment;
        hops += 1;
    }
    if is_global_environment_at_hops(vm, current_environment, hops, identifier) {
        cache.get().set(EnvironmentCoordinate {
            hops: EnvironmentCoordinate::INVALID_MARKER,
            index: hops,
        });
    }
}

fn running_lexical_environment(vm: &Vm) -> Gc<Environment> {
    running_execution_context_environment(vm, EnvironmentMode::Lexical)
}

fn asm_initialize_or_set_binding(
    vm: &Vm,
    pc: u32,
    environment_mode: EnvironmentMode,
    initialization_mode: BindingInitializationMode,
    strict: Strict,
    value: Value,
    cache: EnvironmentCoordinate,
) -> SlowPathControl {
    assert!(cache.is_valid());

    let environment = environment_at_hops(running_execution_context_environment(vm, environment_mode), cache.hops);

    if initialization_mode == BindingInitializationMode::Initialize {
        asm_try!(
            vm,
            pc,
            as_declarative(&environment).initialize_binding_direct(
                vm,
                cache.index as usize,
                value,
                InitializeBindingHint::Normal
            )
        );
    } else {
        asm_try!(
            vm,
            pc,
            as_declarative(&environment).set_mutable_binding_direct(
                vm,
                cache.index as usize,
                value,
                strict == Strict::Yes
            )
        );
    }
    continue_after_instruction(pc)
}

#[allow(clippy::too_many_arguments)]
fn asm_dynamic_initialize_or_set_binding(
    vm: &Vm,
    pc: u32,
    environment_mode: EnvironmentMode,
    initialization_mode: BindingInitializationMode,
    identifier_index: &IdentifierTableIndex,
    strict: Strict,
    value: Value,
    cache: &EnvironmentCoordinateCacheSlot,
) -> SlowPathControl {
    let environment = running_execution_context_environment(vm, environment_mode);

    if let Some(cached_environment) = get_cached_environment(environment, cache.get()) {
        let index = cache.get().get().index as usize;
        match initialization_mode {
            BindingInitializationMode::Initialize => {
                asm_try!(
                    vm,
                    pc,
                    cached_environment.initialize_binding_direct(vm, index, value, InitializeBindingHint::Normal)
                );
            }
            BindingInitializationMode::Set => {
                asm_try!(
                    vm,
                    pc,
                    cached_environment.set_mutable_binding_direct(vm, index, value, strict == Strict::Yes)
                );
            }
        }
        return continue_after_instruction(pc);
    }

    let reference = asm_try!(
        vm,
        pc,
        vm.resolve_binding(&get_identifier(vm, identifier_index), strict, Some(environment))
    );
    cache.update(environment, reference.environment_coordinate());
    match initialization_mode {
        BindingInitializationMode::Initialize => {
            asm_try!(
                vm,
                pc,
                reference.initialize_referenced_binding(vm, value, InitializeBindingHint::Normal)
            );
        }
        BindingInitializationMode::Set => {
            asm_try!(vm, pc, reference.put_value(vm, value));
        }
    }
    continue_after_instruction(pc)
}

pub fn get_binding(
    vm: &Vm,
    pc: u32,
    instruction: &op::GetBinding,
    values: &mut op::GetBindingValues,
) -> SlowPathControl {
    let next_pc = asm_get_binding(
        vm,
        pc,
        &mut values.dst,
        instruction.cache.get(),
        AsmBindingIsKnownToBeInitialized::No,
    );
    advance_or_continue(pc, next_pc, op::GetBinding::LENGTH)
}

/// Only JIT code calls this: the interpreter reads initialized bindings inline.
pub fn get_initialized_binding(
    vm: &Vm,
    pc: u32,
    instruction: &op::GetInitializedBinding,
    values: &mut op::GetInitializedBindingValues,
) -> SlowPathControl {
    let next_pc = asm_get_binding(
        vm,
        pc,
        &mut values.dst,
        instruction.cache.get(),
        AsmBindingIsKnownToBeInitialized::Yes,
    );
    advance_or_continue(pc, next_pc, op::GetInitializedBinding::LENGTH)
}

/// Only JIT code calls this: the interpreter initializes bindings inline.
pub fn initialize_lexical_binding(
    vm: &Vm,
    pc: u32,
    instruction: &op::InitializeLexicalBinding,
    values: &mut op::InitializeLexicalBindingValues,
) -> SlowPathControl {
    let next_pc = asm_initialize_or_set_binding(
        vm,
        pc,
        EnvironmentMode::Lexical,
        BindingInitializationMode::Initialize,
        strict_at(vm, pc),
        values.src,
        instruction.cache.get(),
    );
    advance_or_continue(pc, next_pc, op::InitializeLexicalBinding::LENGTH)
}

/// Only JIT code calls this: the interpreter initializes bindings inline.
pub fn initialize_variable_binding(
    vm: &Vm,
    pc: u32,
    instruction: &op::InitializeVariableBinding,
    values: &mut op::InitializeVariableBindingValues,
) -> SlowPathControl {
    let next_pc = asm_initialize_or_set_binding(
        vm,
        pc,
        EnvironmentMode::Var,
        BindingInitializationMode::Initialize,
        strict_at(vm, pc),
        values.src,
        instruction.cache.get(),
    );
    advance_or_continue(pc, next_pc, op::InitializeVariableBinding::LENGTH)
}

pub fn dynamic_get_binding(
    vm: &Vm,
    pc: u32,
    instruction: &op::DynamicGetBinding,
    values: &mut op::DynamicGetBindingValues,
) -> SlowPathControl {
    let cache = EnvironmentCoordinateCacheSlot::of_running_executable(vm, instruction.cache.into());
    let next_pc = asm_dynamic_get_binding(
        vm,
        pc,
        &mut values.dst,
        &instruction.identifier,
        strict_at(vm, pc),
        &cache,
        AsmBindingIsKnownToBeInitialized::No,
    );
    advance_or_continue(pc, next_pc, op::DynamicGetBinding::LENGTH)
}

pub fn dynamic_get_initialized_binding(
    vm: &Vm,
    pc: u32,
    instruction: &op::DynamicGetInitializedBinding,
    values: &mut op::DynamicGetInitializedBindingValues,
) -> SlowPathControl {
    let cache = EnvironmentCoordinateCacheSlot::of_running_executable(vm, instruction.cache.into());
    let next_pc = asm_dynamic_get_binding(
        vm,
        pc,
        &mut values.dst,
        &instruction.identifier,
        strict_at(vm, pc),
        &cache,
        AsmBindingIsKnownToBeInitialized::Yes,
    );
    advance_or_continue(pc, next_pc, op::DynamicGetInitializedBinding::LENGTH)
}

pub fn get_callee_and_this(
    vm: &Vm,
    pc: u32,
    instruction: &op::GetCalleeAndThisFromEnvironment,
    values: &mut op::GetCalleeAndThisFromEnvironmentValues,
) -> SlowPathControl {
    let cache = instruction.cache.get();
    assert!(cache.is_valid());

    let environment = environment_at_hops(running_lexical_environment(vm), cache.hops);

    let callee = asm_try!(
        vm,
        pc,
        as_declarative(&environment).get_binding_value_direct(vm, cache.index as usize)
    );
    values.callee = callee;
    let mut this_value = Value::UNDEFINED;
    if let Some(base_object) = environment.with_base_object() {
        this_value = Value::from_object(base_object);
    }
    values.this_value = this_value;
    SlowPathControl::continue_at(pc + op::GetCalleeAndThisFromEnvironment::LENGTH)
}

pub fn dynamic_get_callee_and_this(
    vm: &Vm,
    pc: u32,
    instruction: &op::DynamicGetCalleeAndThisFromEnvironment,
    values: &mut op::DynamicGetCalleeAndThisFromEnvironmentValues,
) -> SlowPathControl {
    let cache = EnvironmentCoordinateCacheSlot::of_running_executable(vm, instruction.cache.into());
    let next_pc = asm_dynamic_get_callee_and_this_from_environment(
        vm,
        pc,
        &mut values.callee,
        &mut values.this_value,
        &instruction.identifier,
        strict_at(vm, pc),
        &cache,
    );
    advance_or_continue(pc, next_pc, op::DynamicGetCalleeAndThisFromEnvironment::LENGTH)
}

pub fn get_import_meta(
    vm: &Vm,
    pc: u32,
    _instruction: &op::GetImportMeta,
    values: &mut op::GetImportMetaValues,
) -> SlowPathControl {
    values.dst = Value::from_object(vm.get_import_meta());
    SlowPathControl::continue_at(pc + op::GetImportMeta::LENGTH)
}

pub fn get_import(vm: &Vm, pc: u32, instruction: &op::GetImport, values: &mut op::GetImportValues) -> SlowPathControl {
    let ScriptOrModule::Module(module) = running_execution_context(vm).script_or_module() else {
        unreachable!("GetImport only runs in the code of a module");
    };
    let module = module
        .downcast::<SourceTextModule>()
        .expect("GetImport only runs in the code of a Source Text Module Record");
    let identifier = get_identifier(vm, &instruction.identifier);
    values.dst = asm_try!(
        vm,
        pc,
        module.get_imported_binding_value(vm, instruction.import_index, &identifier)
    );
    SlowPathControl::continue_at(pc + op::GetImport::LENGTH)
}

pub fn get_new_target(
    vm: &Vm,
    pc: u32,
    _instruction: &op::GetNewTarget,
    values: &mut op::GetNewTargetValues,
) -> SlowPathControl {
    values.dst = vm.get_new_target();
    SlowPathControl::continue_at(pc + op::GetNewTarget::LENGTH)
}

pub fn get_global(vm: &Vm, pc: u32, instruction: &op::GetGlobal, values: &mut op::GetGlobalValues) -> SlowPathControl {
    let strict = strict_at(vm, pc);
    match asm_try!(
        vm,
        pc,
        global_variable_value(
            vm,
            &instruction.identifier,
            current_executable(vm).global_variable_cache(instruction.cache.into()),
            instruction.cache.into(),
            strict
        )
    ) {
        Some(value) => {
            values.dst = value;
            SlowPathControl::continue_at(pc + op::GetGlobal::LENGTH)
        }
        None => throw_error(
            vm,
            pc,
            ErrorKind::ReferenceError,
            ErrorType::UnknownIdentifier,
            &[&get_identifier(vm, &instruction.identifier)],
        ),
    }
}

/// `typeof` of a global variable, "undefined" if it is unresolvable.
pub fn typeof_global(
    vm: &Vm,
    pc: u32,
    instruction: &op::TypeofGlobal,
    values: &mut op::TypeofGlobalValues,
) -> SlowPathControl {
    let strict = strict_at(vm, pc);
    let value = asm_try!(
        vm,
        pc,
        global_variable_value(
            vm,
            &instruction.identifier,
            current_executable(vm).global_variable_cache(instruction.cache.into()),
            instruction.cache.into(),
            strict
        )
    );
    values.dst = Value::from_string(value.unwrap_or(Value::UNDEFINED).typeof_(vm));
    SlowPathControl::continue_at(pc + op::TypeofGlobal::LENGTH)
}

/// The value of the global variable `identifier`, a binding of the global declarative environment or a property of the
/// global object, found through the global variable cache `cache`, which this updates. Returns nothing if there is no
/// such variable.
fn global_variable_value(
    vm: &Vm,
    identifier: &IdentifierTableIndex,
    cache: &GlobalVariableCache,
    cache_index: u32,
    strict: Strict,
) -> ThrowCompletionOr<Option<Value>> {
    // NB: Sites past the last slot share it, and what one of them remembers means nothing for the others.
    let _forget = (cache_index == UNCACHED_SITE).then(|| ScopeGuard::new(|| cache.reset()));
    let binding_object = vm.global_object();
    let declarative_record = vm.global_declarative_environment();

    let shape = binding_object.shape();
    if cache.environment_serial_number.get() == declarative_record.environment_serial_number() {
        if let Some(entry) = cache.first_entry()
            && entry.shape == Some(ShapeKey::of(shape))
        {
            let value = binding_object.get_direct(entry.property_offset);
            return get_cached_property_value(vm, value, Value::from_object(binding_object)).map(Some);
        }

        if cache.has_environment_binding_index.get() {
            return declarative_record
                .get_binding_value_direct(vm, cache.environment_binding_index.get() as usize)
                .map(Some);
        }
    }

    cache.reset();
    cache
        .environment_serial_number
        .set(declarative_record.environment_serial_number());

    let identifier = get_identifier(vm, identifier);

    let mut offset = None;
    if declarative_record.has_binding(&identifier, Some(&mut offset))? {
        let offset = offset.expect("the global declarative record reports the index of its bindings");
        cache.environment_binding_index.set(offset as u32);
        cache.has_environment_binding_index.set(true);
        return declarative_record
            .get_binding_value(vm, &identifier, strict == Strict::Yes)
            .map(Some);
    }

    let identifier_key = PropertyKey::from(identifier);
    if binding_object.has_property(vm, &identifier_key)? {
        let shape_key = ShapeKey::of(shape);
        let mut cacheable_metadata = CacheableGetPropertyMetadata::default();
        let value = binding_object.internal_get(
            vm,
            &identifier_key,
            Value::from_object(binding_object),
            Some(&mut cacheable_metadata),
            PropertyLookupPhase::OwnProperty,
        )?;
        if cacheable_metadata.r#type == CacheableGetPropertyMetadataType::GetOwnProperty
            && ShapeKey::of(binding_object.shape()) == shape_key
        {
            cache.update(PropertyLookupCacheEntryType::GetOwnProperty, |entry| {
                entry.shape = Some(shape_key);
                entry.property_offset = cacheable_metadata
                    .property_offset
                    .expect("an own property get reports its offset");
            });
        }
        return Ok(Some(value));
    }

    Ok(None)
}

pub fn set_global(vm: &Vm, pc: u32, instruction: &op::SetGlobal, values: &mut op::SetGlobalValues) -> SlowPathControl {
    let binding_object = vm.global_object();
    let declarative_record = vm.global_declarative_environment();
    let executable = current_executable(vm);
    let cache = || executable.global_variable_cache(instruction.cache.into());
    // NB: Sites past the last slot share it, and what one of them remembers means nothing for the others.
    let _forget = (u32::from(instruction.cache) == UNCACHED_SITE).then(|| ScopeGuard::new(|| cache().reset()));
    let shape = binding_object.shape();
    let src = values.src;
    let strict = strict_at(vm, pc);

    if cache().environment_serial_number.get() == declarative_record.environment_serial_number() {
        if let Some(entry) = cache().first_entry()
            && entry.shape == Some(ShapeKey::of(shape))
        {
            let value = binding_object.get_direct(entry.property_offset);
            if value.is_accessor() {
                // 10.1.9.2 OrdinarySetWithOwnDescriptor ( O, P, V, Receiver, ownDesc ), https://tc39.es/ecma262/#sec-ordinarysetwithowndescriptor
                // NB: Steps 4 to 7, for the accessor that the cache found.
                // 4. Let setter be ownDesc.[[Set]].
                // 5. If setter is undefined, return false.
                // NB: The path with no cache does that.
                if let Some(setter) = value.as_accessor().setter() {
                    let this_value = accessor_this_value(&setter, Value::from_object(binding_object));
                    let setter = Value::from_object(setter);

                    // 6. Perform ? Call(setter, Receiver, « V »).
                    asm_try!(vm, pc, call(vm, setter, this_value, &[src]));

                    // 7. Return true.
                    return SlowPathControl::continue_at(pc + op::SetGlobal::LENGTH);
                }
            } else if entry.writes_data_property {
                binding_object.put_direct_from_cache(entry.property_offset, src);
                return SlowPathControl::continue_at(pc + op::SetGlobal::LENGTH);
            }
        }

        if cache().has_environment_binding_index.get() {
            asm_try!(
                vm,
                pc,
                declarative_record.set_mutable_binding_direct(
                    vm,
                    cache().environment_binding_index.get() as usize,
                    src,
                    strict == Strict::Yes
                )
            );
            return SlowPathControl::continue_at(pc + op::SetGlobal::LENGTH);
        }
    }

    cache().reset();
    cache()
        .environment_serial_number
        .set(declarative_record.environment_serial_number());

    let identifier = get_identifier(vm, &instruction.identifier);

    let mut offset = None;
    if asm_try!(vm, pc, declarative_record.has_binding(&identifier, Some(&mut offset))) {
        let offset = offset.expect("the global declarative record reports the index of its bindings");
        // NB: Fast paths assign the binding through the cache from now on, without telling the environment.
        declarative_record.note_binding_assignment(vm, offset);
        cache().environment_binding_index.set(offset as u32);
        cache().has_environment_binding_index.set(true);
        asm_try!(
            vm,
            pc,
            declarative_record.set_mutable_binding(vm, &identifier, src, strict == Strict::Yes)
        );
        return SlowPathControl::continue_at(pc + op::SetGlobal::LENGTH);
    }

    let identifier_key = PropertyKey::from(identifier.clone());
    if asm_try!(vm, pc, binding_object.has_property(vm, &identifier_key)) {
        let shape_key = ShapeKey::of(shape);
        let mut cacheable_metadata = CacheableSetPropertyMetadata::default();
        let success = asm_try!(
            vm,
            pc,
            binding_object.internal_set(
                vm,
                &identifier_key,
                src,
                Value::from_object(binding_object),
                Some(&mut cacheable_metadata),
                PropertyLookupPhase::OwnProperty,
            )
        );
        if !success && strict == Strict::Yes {
            let property_or_error = binding_object.internal_get_own_property(vm, &identifier_key);
            if let Ok(property) = property_or_error
                && let Some(property) = property
                && !property.writable.unwrap_or(true)
            {
                return throw_error(
                    vm,
                    pc,
                    ErrorKind::TypeError,
                    ErrorType::DescWriteNonWritable,
                    &[&identifier],
                );
            }
            return throw_error(vm, pc, ErrorKind::TypeError, ErrorType::ObjectSetReturnedFalse, &[]);
        }
        if cacheable_metadata.r#type == CacheableSetPropertyMetadataType::ChangeOwnProperty
            && ShapeKey::of(binding_object.shape()) == shape_key
        {
            cache().update(PropertyLookupCacheEntryType::ChangeOwnProperty, |entry| {
                entry.shape = Some(shape_key);
                entry.property_offset = cacheable_metadata
                    .property_offset
                    .expect("an own property change reports its offset");
                entry.writes_data_property = cacheable_metadata.writes_data_property;
            });
        }
        return SlowPathControl::continue_at(pc + op::SetGlobal::LENGTH);
    }

    let reference = asm_try!(
        vm,
        pc,
        vm.resolve_binding(&identifier, strict, Some(declarative_record.upcast()))
    );
    asm_try!(vm, pc, reference.put_value(vm, src));
    SlowPathControl::continue_at(pc + op::SetGlobal::LENGTH)
}

pub fn import_call(
    vm: &Vm,
    pc: u32,
    _instruction: &op::ImportCall,
    values: &mut op::ImportCallValues,
) -> SlowPathControl {
    let specifier = values.specifier;
    let options_value = values.options;
    values.dst = asm_try!(vm, pc, perform_import_call(vm, specifier, options_value));
    SlowPathControl::continue_at(pc + op::ImportCall::LENGTH)
}

pub fn dynamic_initialize_lexical_binding(
    vm: &Vm,
    pc: u32,
    instruction: &op::DynamicInitializeLexicalBinding,
    values: &mut op::DynamicInitializeLexicalBindingValues,
) -> SlowPathControl {
    let next_pc = asm_dynamic_initialize_or_set_binding(
        vm,
        pc,
        EnvironmentMode::Lexical,
        BindingInitializationMode::Initialize,
        &instruction.identifier,
        strict_at(vm, pc),
        values.src,
        &EnvironmentCoordinateCacheSlot::of_running_executable(vm, instruction.cache.into()),
    );
    advance_or_continue(pc, next_pc, op::DynamicInitializeLexicalBinding::LENGTH)
}

pub fn dynamic_initialize_variable_binding(
    vm: &Vm,
    pc: u32,
    instruction: &op::DynamicInitializeVariableBinding,
    values: &mut op::DynamicInitializeVariableBindingValues,
) -> SlowPathControl {
    let next_pc = asm_dynamic_initialize_or_set_binding(
        vm,
        pc,
        EnvironmentMode::Var,
        BindingInitializationMode::Initialize,
        &instruction.identifier,
        strict_at(vm, pc),
        values.src,
        &EnvironmentCoordinateCacheSlot::of_running_executable(vm, instruction.cache.into()),
    );
    advance_or_continue(pc, next_pc, op::DynamicInitializeVariableBinding::LENGTH)
}

pub fn set_lexical_binding(
    vm: &Vm,
    pc: u32,
    instruction: &op::SetLexicalBinding,
    values: &mut op::SetLexicalBindingValues,
) -> SlowPathControl {
    let next_pc = asm_initialize_or_set_binding(
        vm,
        pc,
        EnvironmentMode::Lexical,
        BindingInitializationMode::Set,
        strict_at(vm, pc),
        values.src,
        instruction.cache.get(),
    );
    advance_or_continue(pc, next_pc, op::SetLexicalBinding::LENGTH)
}

pub fn dynamic_set_lexical_binding(
    vm: &Vm,
    pc: u32,
    instruction: &op::DynamicSetLexicalBinding,
    values: &mut op::DynamicSetLexicalBindingValues,
) -> SlowPathControl {
    let next_pc = asm_dynamic_initialize_or_set_binding(
        vm,
        pc,
        EnvironmentMode::Lexical,
        BindingInitializationMode::Set,
        &instruction.identifier,
        strict_at(vm, pc),
        values.src,
        &EnvironmentCoordinateCacheSlot::of_running_executable(vm, instruction.cache.into()),
    );
    advance_or_continue(pc, next_pc, op::DynamicSetLexicalBinding::LENGTH)
}

pub fn set_variable_binding(
    vm: &Vm,
    pc: u32,
    instruction: &op::SetVariableBinding,
    values: &mut op::SetVariableBindingValues,
) -> SlowPathControl {
    let next_pc = asm_initialize_or_set_binding(
        vm,
        pc,
        EnvironmentMode::Var,
        BindingInitializationMode::Set,
        strict_at(vm, pc),
        values.src,
        instruction.cache.get(),
    );
    advance_or_continue(pc, next_pc, op::SetVariableBinding::LENGTH)
}

pub fn dynamic_set_variable_binding(
    vm: &Vm,
    pc: u32,
    instruction: &op::DynamicSetVariableBinding,
    values: &mut op::DynamicSetVariableBindingValues,
) -> SlowPathControl {
    let next_pc = asm_dynamic_initialize_or_set_binding(
        vm,
        pc,
        EnvironmentMode::Var,
        BindingInitializationMode::Set,
        &instruction.identifier,
        strict_at(vm, pc),
        values.src,
        &EnvironmentCoordinateCacheSlot::of_running_executable(vm, instruction.cache.into()),
    );
    advance_or_continue(pc, next_pc, op::DynamicSetVariableBinding::LENGTH)
}

/// What evaluating a block function in non-strict program code does in place of FunctionDeclaration Evaluation:
/// GlobalDeclarationInstantiation step 12.b.ii.2.a.ii.3 for a script, EvalDeclarationInstantiation step 13.b.ii.7.b for
/// an eval. Declaration instantiation decides whether it applies, which gets decided again here.
pub fn set_variable_binding_of_block_function(
    vm: &Vm,
    pc: u32,
    instruction: &op::SetVariableBindingOfBlockFunction,
    values: &mut op::SetVariableBindingOfBlockFunctionValues,
) -> SlowPathControl {
    let next = pc + op::SetVariableBindingOfBlockFunction::LENGTH;
    let name = get_identifier(vm, &instruction.identifier);
    let context = running_execution_context(vm);
    let variable_environment = context
        .variable_environment()
        .expect("program code has a VariableEnvironment");
    let mut environment = context
        .lexical_environment
        .get()
        .expect("program code has a LexicalEnvironment");
    for _ in 0..instruction.program_environment_depth {
        environment = environment
            .outer_environment()
            .expect("the environment of the program encloses the running one");
    }

    // NB: This is the walk of EvalDeclarationInstantiation step 13.b.ii.4. The lexical environment of a script is its
    //     variable environment, so only an eval gets through it.
    while environment != variable_environment {
        if !environment.is_object_environment()
            && environment.has_binding(vm, &name, None).must()
            && !environment.is_catch_environment()
        {
            return SlowPathControl::continue_at(next);
        }
        environment = environment
            .outer_environment()
            .expect("the variable environment encloses the lexical environment");
    }
    if let Some(global_environment) = variable_environment.downcast::<GlobalEnvironment>() {
        // NB: This is GlobalDeclarationInstantiation step 12.b.ii.2.a and EvalDeclarationInstantiation step 13.b.ii.5.
        let is_definable = !global_environment.has_lexical_declaration(&name)
            && asm_try!(vm, pc, global_environment.can_declare_global_var(vm, &name));
        if !is_definable {
            return SlowPathControl::continue_at(next);
        }
    }

    // Perform ? globalEnv.SetMutableBinding(funcName, funcObj, false).
    asm_try!(
        vm,
        pc,
        variable_environment.set_mutable_binding(vm, &name, values.src, false)
    );
    SlowPathControl::continue_at(next)
}

pub fn resolve_binding(
    vm: &Vm,
    pc: u32,
    instruction: &op::ResolveBinding,
    values: &mut op::ResolveBindingValues,
) -> SlowPathControl {
    let identifier = get_identifier(vm, &instruction.identifier);
    let reference = asm_try!(vm, pc, vm.resolve_binding(&identifier, strict_at(vm, pc), None));
    if reference.is_unresolvable() {
        values.dst = Value::NULL;
        return SlowPathControl::continue_at(pc + op::ResolveBinding::LENGTH);
    }

    assert!(reference.is_environment_reference());
    values.dst = Value::from_environment(reference.base_environment());
    SlowPathControl::continue_at(pc + op::ResolveBinding::LENGTH)
}

/// Whether ResolveBinding of an identifier the compiler found no binding of before the global environment finds a
/// binding, the global environment's.
pub fn resolve_global_binding(
    vm: &Vm,
    pc: u32,
    instruction: &op::ResolveGlobalBinding,
    values: &mut op::ResolveGlobalBindingValues,
) -> SlowPathControl {
    let identifier = get_identifier(vm, &instruction.identifier);
    let reference = asm_try!(vm, pc, vm.resolve_binding(&identifier, strict_at(vm, pc), None));
    let is_resolvable = !reference.is_unresolvable();
    if is_resolvable {
        let global_environment = vm
            .current_realm()
            .expect("a binding is resolved in a realm")
            .global_environment();
        assert!(reference.base_environment() == global_environment.upcast());
    }
    values.dst = Value::from_bool(is_resolvable);
    SlowPathControl::continue_at(pc + op::ResolveGlobalBinding::LENGTH)
}

pub fn resolve_super_base(
    vm: &Vm,
    pc: u32,
    _instruction: &op::ResolveSuperBase,
    values: &mut op::ResolveSuperBaseValues,
) -> SlowPathControl {
    // OPTIMIZATION: GetSuperBase() of the function environment, for a running function whose frame answers for it.
    if let Some(function) = function_with_frame_as_this_environment(vm) {
        let home_object = function.home_object().expect("super is only resolved in a method");
        values.dst =
            asm_try!(vm, pc, home_object.internal_get_prototype_of(vm)).map_or(Value::NULL, Value::from_object);
        return SlowPathControl::continue_at(pc + op::ResolveSuperBase::LENGTH);
    }
    let environment = get_this_environment(vm)
        .downcast::<FunctionEnvironment>()
        .expect("super is only resolved in a function environment");
    assert!(environment.has_super_binding());
    let base_value = asm_try!(vm, pc, environment.get_super_base(vm));
    values.dst = base_value;
    SlowPathControl::continue_at(pc + op::ResolveSuperBase::LENGTH)
}

pub fn get_resolved_binding(
    vm: &Vm,
    pc: u32,
    instruction: &op::GetResolvedBinding,
    values: &mut op::GetResolvedBindingValues,
) -> SlowPathControl {
    let identifier = get_identifier(vm, &instruction.identifier);
    let strict = strict_at(vm, pc);
    let reference = if values.environment.is_null() {
        Reference::with_base_type(BaseType::Unresolvable, PropertyKey::from(identifier), strict)
    } else {
        Reference::with_base_environment(values.environment.as_environment(), identifier, strict, None)
    };
    values.dst = asm_try!(vm, pc, reference.get_value(vm));
    SlowPathControl::continue_at(pc + op::GetResolvedBinding::LENGTH)
}

pub fn set_resolved_binding(
    vm: &Vm,
    pc: u32,
    instruction: &op::SetResolvedBinding,
    values: &mut op::SetResolvedBindingValues,
) -> SlowPathControl {
    let identifier = get_identifier(vm, &instruction.identifier);
    let strict = strict_at(vm, pc);
    let environment = values.environment;
    let reference = if environment.is_null() {
        Reference::with_base_type(BaseType::Unresolvable, PropertyKey::from(identifier), strict)
    } else {
        Reference::with_base_environment(environment.as_environment(), identifier, strict, None)
    };
    asm_try!(vm, pc, reference.put_value(vm, values.src));
    SlowPathControl::continue_at(pc + op::SetResolvedBinding::LENGTH)
}

pub fn typeof_binding(
    vm: &Vm,
    pc: u32,
    instruction: &op::TypeofBinding,
    values: &mut op::TypeofBindingValues,
) -> SlowPathControl {
    let cache = instruction.cache.get();
    assert!(cache.is_valid());

    let environment = environment_at_hops(running_lexical_environment(vm), cache.hops);

    let value = asm_try!(
        vm,
        pc,
        as_declarative(&environment).get_binding_value_direct(vm, cache.index as usize)
    );
    values.dst = Value::from_string(value.typeof_(vm));
    SlowPathControl::continue_at(pc + op::TypeofBinding::LENGTH)
}

pub fn dynamic_typeof_binding(
    vm: &Vm,
    pc: u32,
    instruction: &op::DynamicTypeofBinding,
    values: &mut op::DynamicTypeofBindingValues,
) -> SlowPathControl {
    let cache = EnvironmentCoordinateCacheSlot::of_running_executable(vm, instruction.cache.into());
    let current_environment = running_lexical_environment(vm);
    if let Some(environment) = get_cached_environment(current_environment, cache.get()) {
        let value = asm_try!(
            vm,
            pc,
            environment.get_binding_value_direct(vm, cache.get().get().index as usize)
        );
        values.dst = Value::from_string(value.typeof_(vm));
        return SlowPathControl::continue_at(pc + op::DynamicTypeofBinding::LENGTH);
    }

    let reference = asm_try!(
        vm,
        pc,
        vm.resolve_binding(&get_identifier(vm, &instruction.identifier), strict_at(vm, pc), None)
    );
    if reference.is_unresolvable() {
        values.dst = Value::from_string(PrimitiveString::create_from_fly_string(
            vm,
            &Utf16FlyString::from_utf8("undefined"),
        ));
        return SlowPathControl::continue_at(pc + op::DynamicTypeofBinding::LENGTH);
    }

    cache.update(current_environment, reference.environment_coordinate());
    let value = asm_try!(vm, pc, reference.get_value(vm));
    values.dst = Value::from_string(value.typeof_(vm));
    SlowPathControl::continue_at(pc + op::DynamicTypeofBinding::LENGTH)
}

#[cold]
fn report_wrong_environment_coordinate(
    name: &Utf16FlyString,
    coordinate: EnvironmentCoordinate,
    hop: u32,
    reason: &str,
) -> ! {
    panic!(
        "Environment coordinate for '{}' ({} hops, index {}) is wrong at hop {hop}: {reason}",
        Utf16View::of_fly_string(name).to_utf8(),
        coordinate.hops,
        coordinate.index
    )
}

pub fn verify_environment_coordinate(
    vm: &Vm,
    pc: u32,
    instruction: &op::VerifyEnvironmentCoordinate,
    _values: &mut op::VerifyEnvironmentCoordinateValues,
) -> SlowPathControl {
    let coordinate = instruction.coordinate.get();
    assert!(coordinate.is_valid());

    let name = get_identifier(vm, &instruction.identifier);
    let context = running_execution_context(vm);
    let mut environment = match environment_mode_of(instruction.mode) {
        EnvironmentMode::Lexical => context.lexical_environment.get(),
        EnvironmentMode::Var => context.variable_environment(),
    };

    let mut hop = 0;
    loop {
        let Some(current_environment) = environment else {
            report_wrong_environment_coordinate(&name, coordinate, hop, "the environment chain ends");
        };
        let Some(declarative_environment) = current_environment.as_declarative_environment() else {
            report_wrong_environment_coordinate(&name, coordinate, hop, "the environment is not declarative");
        };
        if hop == coordinate.hops {
            if declarative_environment.binding_index(&name) != Some(coordinate.index as usize) {
                report_wrong_environment_coordinate(
                    &name,
                    coordinate,
                    hop,
                    "the environment has no binding at the index",
                );
            }
            break;
        }
        if current_environment.has_binding(vm, &name, None).must() {
            report_wrong_environment_coordinate(&name, coordinate, hop, "a closer environment binds the name");
        }
        environment = current_environment.outer_environment();
        hop += 1;
    }

    SlowPathControl::continue_at(pc + op::VerifyEnvironmentCoordinate::LENGTH)
}

pub fn create_variable_slow_path(
    vm: &Vm,
    pc: u32,
    instruction: &op::CreateVariable,
    _values: &mut op::CreateVariableValues,
) -> SlowPathControl {
    let name = get_identifier(vm, &instruction.identifier);
    asm_try!(
        vm,
        pc,
        create_variable(
            vm,
            &name,
            environment_mode_of(instruction.mode),
            instruction.is_global,
            instruction.is_immutable,
            instruction.is_strict,
        )
    );
    SlowPathControl::continue_at(pc + op::CreateVariable::LENGTH)
}

pub fn enter_object_environment(
    vm: &Vm,
    pc: u32,
    _instruction: &op::EnterObjectEnvironment,
    values: &mut op::EnterObjectEnvironmentValues,
) -> SlowPathControl {
    let object = asm_try!(vm, pc, values.object.to_object(vm));
    let context = running_execution_context(vm);
    let old_environment = context.lexical_environment.get();
    let new_environment = new_object_environment(vm, object, true, old_environment);
    values.dst = Value::from_environment(new_environment);
    context.lexical_environment.set(Some(new_environment.upcast()));
    SlowPathControl::continue_at(pc + op::EnterObjectEnvironment::LENGTH)
}

pub fn create_immutable_binding(
    vm: &Vm,
    pc: u32,
    instruction: &op::CreateImmutableBinding,
    values: &mut op::CreateImmutableBindingValues,
) -> SlowPathControl {
    let environment = values.environment.as_environment();
    asm_try!(
        vm,
        pc,
        environment.create_immutable_binding(
            vm,
            &get_identifier(vm, &instruction.identifier),
            instruction.strict_binding
        )
    );
    SlowPathControl::continue_at(pc + op::CreateImmutableBinding::LENGTH)
}

pub fn create_mutable_binding(
    vm: &Vm,
    pc: u32,
    instruction: &op::CreateMutableBinding,
    values: &mut op::CreateMutableBindingValues,
) -> SlowPathControl {
    let environment = values.environment.as_environment();
    asm_try!(
        vm,
        pc,
        environment.create_mutable_binding(
            vm,
            &get_identifier(vm, &instruction.identifier),
            instruction.can_be_deleted
        )
    );
    SlowPathControl::continue_at(pc + op::CreateMutableBinding::LENGTH)
}

pub fn create_lexical_environment_slow_path(
    vm: &Vm,
    pc: u32,
    instruction: &op::CreateLexicalEnvironment,
    values: &mut op::CreateLexicalEnvironmentValues,
) -> SlowPathControl {
    let parent = values.parent.as_environment();
    let executable = current_executable(vm);
    let environment = create_lexical_environment(
        vm,
        parent,
        executable.environment_shape_cache(instruction.shape_cache),
        instruction.capacity,
        instruction.is_catch_environment,
    );
    values.dst = Value::from_environment(environment);
    running_execution_context(vm)
        .lexical_environment
        .set(Some(environment.upcast()));
    SlowPathControl::continue_at(pc + op::CreateLexicalEnvironment::LENGTH)
}

pub fn create_private_environment(
    vm: &Vm,
    pc: u32,
    _instruction: &op::CreatePrivateEnvironment,
    _values: &mut op::CreatePrivateEnvironmentValues,
) -> SlowPathControl {
    let running_execution_context = running_execution_context(vm);
    let outer_private_environment = running_execution_context.private_environment();
    running_execution_context.set_private_environment(Some(new_private_environment(vm, outer_private_environment)));
    SlowPathControl::continue_at(pc + op::CreatePrivateEnvironment::LENGTH)
}

/// The var environment shape cache of the active function's shared data, when `capacity` is its var binding count:
/// Vm::active_shared_function_data() with SharedFunctionInstanceData::var_environment_bindings_count() and
/// var_environment_shape_cache(). Only code that runs without a function object has no shared data.
/// The active function's var environment shape cache, if this environment is the one its shared data describes.
fn var_environment_shape_cache_of_active_function(vm: &Vm, capacity: u32) -> Option<EnvironmentShapeCache> {
    let shared_data = vm.active_shared_function_data()?;
    (capacity as usize == shared_data.var_environment_bindings_count())
        .then(|| shared_data.var_environment_shape_cache())
}

pub fn create_variable_environment_slow_path(
    vm: &Vm,
    pc: u32,
    instruction: &op::CreateVariableEnvironment,
    _values: &mut op::CreateVariableEnvironmentValues,
) -> SlowPathControl {
    let running_execution_context = running_execution_context(vm);
    let shape_cache = var_environment_shape_cache_of_active_function(vm, instruction.capacity);
    let var_environment = create_variable_environment(
        vm,
        running_execution_context
            .lexical_environment
            .get()
            .expect("the running execution context has a lexical environment"),
        shape_cache,
        instruction.capacity,
    );
    running_execution_context.set_variable_environment(Some(var_environment.upcast()));
    running_execution_context
        .lexical_environment
        .set(Some(var_environment.upcast()));
    SlowPathControl::continue_at(pc + op::CreateVariableEnvironment::LENGTH)
}

pub fn delete_variable(
    vm: &Vm,
    pc: u32,
    instruction: &op::DeleteVariable,
    values: &mut op::DeleteVariableValues,
) -> SlowPathControl {
    let string = get_identifier(vm, &instruction.identifier);
    let reference = asm_try!(vm, pc, vm.resolve_binding(&string, strict_at(vm, pc), None));
    let result = asm_try!(vm, pc, reference.delete_(vm));
    values.dst = Value::from_bool(result);
    SlowPathControl::continue_at(pc + op::DeleteVariable::LENGTH)
}

pub fn resolve_this_binding(
    vm: &Vm,
    pc: u32,
    _instruction: &op::ResolveThisBinding,
    _values: &mut op::ResolveThisBindingValues,
) -> SlowPathControl {
    let running_execution_context = running_execution_context(vm);
    let cached_this_value = running_execution_context.register(register::THIS_VALUE);
    if !cached_this_value.get().is_empty() {
        return SlowPathControl::continue_at(pc + op::ResolveThisBinding::LENGTH);
    }

    cached_this_value.set(asm_try!(vm, pc, vm.resolve_this_binding()));
    SlowPathControl::continue_at(pc + op::ResolveThisBinding::LENGTH)
}
