/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;

#[repr(C)]
pub struct FfiNativeRuleTarget {
    pub identity: u64,
    pub declaration_version: u32,
    pub source_identity: u64,
    pub declarations: *const c_void,
    pub layer_name: *const u16,
    pub layer_name_length: usize,
    pub has_container_conditions: bool,
    pub origin: FfiCascadeOrigin,
    /// A reference to the rules of the shared compiled sheet the source identity names, or null.
    pub shared_rules: *const c_void,
}

/// Queues a native declaration edit for the rule that owns the declarations, where the host published that rule to the
/// sheet `sheet`, and answers whether they declare transitions. `notify` hears of it first, with no engine borrowed.
pub(crate) fn native_rule_declarations_changed(
    host: &DocumentHost,
    sheet: u32,
    rule: &crate::css::rule::NativeRule,
    notify: impl FnOnce(),
) -> bool {
    let Some(identity) = rule
        .declaration_owner_identity()
        .filter(|&identity| host.published_rules().contains(sheet, identity))
    else {
        return false;
    };
    notify();
    let declarations = rule.cascade_declarations();
    let transitions = declarations
        .as_ref()
        .is_some_and(|declarations| declares_transitions(declarations.properties()));
    host.write_rules(RuleWrite::RuleDeclarations { identity, declarations });
    transitions
}

/// Retires a native subtree from the sheet `sheet`, and queues the removal of the rules the host published there.
/// `begin` hears whether the change bumps the style environment and removes a counter style, and `notify` whether each
/// removed rule declares a layer, with no graph borrowed.
pub(crate) fn remove_native_rule(
    host: &DocumentHost,
    native: &crate::css::style_sheet::NativeStyleSheet,
    rule: &crate::css::rule::NativeRule,
    detached_import: Option<&crate::css::style_sheet::NativeStyleSheet>,
    sheet: u32,
    begin: impl FnOnce(bool, bool),
    mut notify: impl FnMut(bool),
) {
    use crate::css::rule::{NativeRuleType, mutation, read::RuleRef};
    // SAFETY: Native rules belong to Rc allocations.
    let removed = unsafe { mutation::removed_rules(rule, native, detached_import) };
    let changes_environment = RuleRef::Materialized(rule).change_needs_style_environment_bump();
    let has_counter_style = removed
        .iter()
        .any(|rule| RuleRef::Materialized(rule).rule_type() == NativeRuleType::CounterStyle);
    begin(changes_environment, has_counter_style);
    let mut published = Vec::new();
    for rule in removed {
        notify(mutation::declares_layer(&rule));
        let identity = RuleRef::Materialized(&rule).identity();
        if host.published_rules().remove(sheet, identity) {
            published.push(identity);
        }
    }
    if !published.is_empty() {
        host.write_rules(RuleWrite::RemoveRules(published.into()));
    }
}

/// Read a rule's native cascade data without a CSSOM facade.
///
/// On success the caller owns declarations and must release it with
/// rust_declaration_data_release. Layer text is borrowed until the next rule mutation; callers must
/// copy any text needed across such a mutation. Source identity never retains a native sheet.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_native_rule_target(
    host: &DocumentHost,
    read: &crate::render_state::BegunRead,
    rule: u32,
    result: &mut FfiNativeRuleTarget,
) -> bool {
    if !with_engine(read, host, |engine| native_rule_target(engine, rule, result)) {
        return false;
    }
    result.shared_rules = crate::css::style::shared_sheets::shared_compiled_rules(host, result.source_identity).cast();
    true
}

/// [`style_engine_native_rule_target`] on `engine`.
pub fn native_rule_target(engine: &mut StyleEngine, rule: u32, result: &mut FfiNativeRuleTarget) -> bool {
    let Some(target) = rule
        .checked_sub(1)
        .and_then(|id| engine.rules.native_target(RuleID(id)))
    else {
        return false;
    };
    let Some(declarations) = engine.current_rule_block(RuleID(rule - 1)) else {
        return false;
    };
    let origin = engine.rules.sheet_origin(engine.rules.rule_sheet(RuleID(rule - 1)));
    *result = FfiNativeRuleTarget {
        identity: target.identity.get(),
        declaration_version: engine
            .current_rule_version(RuleID(rule - 1))
            .declaration_block
            .map_or(0, |version| version.raw()),
        source_identity: target.source_identity,
        declarations: crate::css::declaration_block::SharedDeclarationBlock::into_raw(declarations).cast(),
        layer_name: target.layer_name().as_ptr(),
        layer_name_length: target.layer_name().len(),
        has_container_conditions: !target.containers().is_empty(),
        origin: match origin {
            CascadeOrigin::Author => FfiCascadeOrigin::Author,
            CascadeOrigin::AuthorPresentationalHint => FfiCascadeOrigin::AuthorPresentationalHint,
            CascadeOrigin::User => FfiCascadeOrigin::User,
            CascadeOrigin::UserAgent => FfiCascadeOrigin::UserAgent,
        },
        shared_rules: std::ptr::null(),
    };
    true
}
