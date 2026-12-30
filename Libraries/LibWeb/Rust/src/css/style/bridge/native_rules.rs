/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;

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
    if let Some(declarations) = &declarations {
        host.engine_memo().note_style_that_may_follow_scrolling(declarations);
    }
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
