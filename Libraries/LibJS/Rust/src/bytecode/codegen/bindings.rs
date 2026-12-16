/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Reading and writing bindings.

use crate::bytecode::instruction::typed as op;
use crate::bytecode::operand::*;

use super::context::Generator;
use super::environment::BindingLocation;
use super::environment::location_for_instructions;

pub(super) fn emit_get_binding(
    generator: &mut Generator<'_>,
    dst: Operand,
    identifier: IdentifierTableIndex,
    known_initialized: bool,
) {
    let location = generator.binding_location_for_identifier(identifier);
    emit_get_binding_at(generator, dst, identifier, location, known_initialized);
}

/// Reads the binding at `location`, as seen from the running lexical environment.
pub(super) fn emit_get_binding_at(
    generator: &mut Generator<'_>,
    dst: Operand,
    identifier: IdentifierTableIndex,
    location: Option<BindingLocation>,
    known_initialized: bool,
) {
    // Prefer an eagerly-computed coordinate when the generator can prove that
    // the binding lives in a known declarative environment. The dynamic forms
    // remain necessary for script and eval code, eval-poisoned scopes, and
    // `with`.
    match (location_for_instructions(location), known_initialized) {
        (Some(BindingLocation::Import(import_index)), _) => generator.put(op::GetImport {
            dst,
            identifier,
            import_index,
        }),
        (Some(binding @ (BindingLocation::Mutable(cache) | BindingLocation::Immutable(cache))), initialized) => {
            let value_feedback = generator.next_value_feedback();
            generator.note_binding_name(identifier);
            if !initialized {
                generator.put(op::GetBinding {
                    value_feedback,
                    dst,
                    cache,
                });
            } else if matches!(binding, BindingLocation::Immutable(_)) {
                generator.put(op::GetImmutableBinding {
                    value_feedback,
                    dst,
                    cache,
                });
            } else {
                generator.put(op::GetInitializedBinding {
                    value_feedback,
                    dst,
                    cache,
                });
            }
        }
        (None, true) => {
            let cache = generator.next_environment_coordinate_cache();
            let value_feedback = generator.next_value_feedback();
            generator.put(op::DynamicGetInitializedBinding {
                value_feedback,
                dst,
                identifier,
                cache,
            });
        }
        (None, false) => {
            let cache = generator.next_environment_coordinate_cache();
            let value_feedback = generator.next_value_feedback();
            generator.put(op::DynamicGetBinding {
                value_feedback,
                dst,
                identifier,
                cache,
            });
        }
    }
}

pub(super) fn emit_dynamic_get_callee_and_this_from_environment(
    generator: &mut Generator<'_>,
    callee: Operand,
    this_value: Operand,
    identifier: IdentifierTableIndex,
) {
    let cache = generator.next_environment_coordinate_cache();
    let value_feedback = generator.next_value_feedback();
    generator.put(op::DynamicGetCalleeAndThisFromEnvironment {
        value_feedback,
        callee,
        this_value,
        identifier,
        cache,
    });
}

pub(super) fn emit_initialize_lexical_binding(
    generator: &mut Generator<'_>,
    identifier: IdentifierTableIndex,
    src: Operand,
) {
    if let Some(cache) = generator.environment_coordinate_for_identifier(identifier) {
        generator.note_binding_name(identifier);
        generator.put(op::InitializeLexicalBinding { cache, src });
    } else {
        let cache = generator.next_environment_coordinate_cache();
        generator.put(op::DynamicInitializeLexicalBinding { identifier, src, cache });
    }
}

pub(super) fn emit_set_lexical_binding(
    generator: &mut Generator<'_>,
    identifier: IdentifierTableIndex,
    src: Operand,
    known_initialized: bool,
) {
    // Only mutable bindings can use the direct store. Leave assignments to immutable
    // names to SetMutableBinding, which checks the TDZ before strictness and can
    // silently ignore an assignment to a named function expression in sloppy code.
    if let Some(BindingLocation::Mutable(cache)) =
        location_for_instructions(generator.binding_location_for_identifier(identifier))
    {
        generator.note_binding_name(identifier);
        if known_initialized {
            generator.put(op::SetInitializedBinding { cache, src });
        } else {
            generator.put(op::SetLexicalBinding { cache, src });
        }
    } else {
        let cache = generator.next_environment_coordinate_cache();
        generator.put(op::DynamicSetLexicalBinding { identifier, src, cache });
    }
}

pub(super) fn emit_set_variable_binding(generator: &mut Generator<'_>, identifier: IdentifierTableIndex, src: Operand) {
    // Var bindings are resolved from vm.variable_environment(), not from the
    // current lexical environment. Use the generator's variable-environment
    // anchor so nested lexical scopes do not affect the coordinate hops.
    // These stores run after parameter initialization and the creation of
    // var bindings with their initial value of undefined.
    if let Some(BindingLocation::Mutable(cache)) =
        location_for_instructions(generator.variable_binding_location_for_identifier(identifier))
    {
        generator.note_binding_name(identifier);
        generator.put(op::SetVariableBinding { cache, src });
    } else {
        let cache = generator.next_environment_coordinate_cache();
        generator.put(op::DynamicSetVariableBinding { identifier, src, cache });
    }
}

pub(super) fn emit_typeof_binding(
    generator: &mut Generator<'_>,
    dst: Operand,
    identifier: IdentifierTableIndex,
    known_initialized: bool,
) {
    let location = location_for_instructions(generator.binding_location_for_identifier(identifier));
    if location.is_none() {
        let cache = generator.next_environment_coordinate_cache();
        generator.put(op::DynamicTypeofBinding { dst, identifier, cache });
        return;
    }
    emit_get_binding_at(generator, dst, identifier, location, known_initialized);
    generator.put(op::Typeof { dst, src: dst });
}

/// Store through the result of ResolveGlobalBinding, which records whether the name was resolvable before the RHS.
pub(super) fn emit_set_resolved_global(
    generator: &mut Generator<'_>,
    identifier: IdentifierTableIndex,
    is_resolvable: Operand,
    cache: u32,
    value: Operand,
) {
    let unresolvable_block = generator.new_label();
    let end_block = generator.new_label();
    generator.jump_unless(is_resolvable, unresolvable_block);
    generator.put(op::SetGlobal {
        identifier,
        src: value,
        cache,
    });
    generator.jump(end_block);

    // NB: PutValue of an unresolvable reference throws a ReferenceError in strict mode code.
    generator.bind_label(unresolvable_block);
    let null = generator.context.constants.add_null();
    generator.put(op::SetResolvedBinding {
        environment: null,
        identifier,
        src: value,
    });
    generator.bind_label(end_block);
}
