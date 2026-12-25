/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The rules the engine matches to an element, in the order its cascade applies them, which tests
//! and DevTools read to see what an element's matching decided without reading its computed style.

use super::super::*;
use super::bloom::AncestorFilter;
use super::matching::{ElementMatch, Matcher};
use super::rules::RuleIndex;
use crate::css::declaration_block::SharedDeclarationBlock;
use crate::css::selector::Specificity;

/// A rule that matches an element.
#[derive(Clone, Copy)]
pub(crate) struct MatchedRule {
    pub(crate) rule: RuleID,
    /// The kind of the pseudo-element the rule targets, or none for the element itself.
    pub(crate) pseudo_element: Option<u8>,
}

/// Where a rule of the engine comes from, and what it declares.
pub(crate) struct RuleSource {
    /// The identity of the native rule.
    pub(crate) identity: u64,
    /// The identity of the native sheet the rule is in.
    pub(crate) sheet_identity: u64,
    pub(crate) origin: CascadeOrigin,
    pub(crate) declarations: SharedDeclarationBlock,
}

/// What matches one element and its pseudo-elements, whatever the container conditions say.
pub(super) fn matches_of(
    state: &RetainedState,
    matcher: &mut Matcher<'_>,
    node: StyleNodeID,
) -> Result<Vec<ElementMatch>, Incomplete> {
    let projection = &state.projection;
    let mut matches = Vec::new();
    let Some(facts) = projection.facts(node) else {
        return Ok(matches);
    };
    let mut filter = AncestorFilter::new();
    for ancestor_row in projection
        .ancestors(node)
        .filter_map(|ancestor| projection.row_of(ancestor))
    {
        for key in super::ancestor_keys_of(ancestor_row) {
            filter.insert(key);
        }
    }
    matcher.match_element(node, facts, &filter, &mut matches)?;
    Ok(matches)
}

/// The rules that match one element, one per rule and target with the greatest specificity among
/// its matching selectors, in the order the cascade applies them. User agent rules are left out
/// unless `include_user_agent` says otherwise.
fn matched_rules(
    state: &RetainedState,
    index: &RuleIndex,
    matcher: &mut Matcher<'_>,
    node: StyleNodeID,
    include_user_agent: bool,
) -> Result<Vec<(RuleID, u8)>, Incomplete> {
    let matches = matches_of(state, matcher, node)?;
    // NB: Container conditions are not applied: the rules behind them are reported as matching,
    //     whatever the container they ask about says.
    let mut merged: Vec<(RuleID, u8, TreeScopeID, Specificity, u32, u32)> = Vec::new();
    for matched in &matches {
        if !include_user_agent && index.entries.placement(matched.entry as usize).origin == CascadeOrigin::UserAgent {
            continue;
        }
        let same_block = |existing: &&mut (RuleID, u8, TreeScopeID, Specificity, u32, u32)| {
            existing.0 == matched.rule && existing.1 == matched.pseudo_kind && existing.2 == matched.scope
        };
        match merged.iter_mut().find(same_block) {
            Some(existing) => {
                existing.3 = existing.3.max(matched.specificity);
                existing.4 = existing.4.min(matched.scope_proximity);
            }
            None => merged.push((
                matched.rule,
                matched.pseudo_kind,
                matched.scope,
                matched.specificity,
                matched.scope_proximity,
                matched.entry,
            )),
        }
    }
    let context_depth_of = |entry: u32| {
        matches
            .iter()
            .find(|matched| matched.entry == entry)
            .map_or(0, |matched| matched.context_depth)
    };
    let mut ordered: Vec<(CascadePriority, RuleID, u8)> = merged
        .into_iter()
        .map(|(rule, pseudo_kind, _, specificity, scope_proximity, first_entry)| {
            let entry = index.entries.view(first_entry as usize);
            let placement = index.entries.placement_of(entry);
            let priority = CascadePriority::new(PriorityInputs {
                origin: placement.origin,
                important: false,
                context_depth: context_depth_of(first_entry),
                element_attachment: ElementAttachment::Rule,
                layer_rank: placement.layer_rank,
                specificity,
                scope_proximity,
                sheet_rank: placement.sheet_rank,
                rule_rank: entry.rule_rank(),
            });
            (priority, rule, pseudo_kind)
        })
        .collect();
    ordered.sort_by_key(|(priority, _, _)| *priority);
    Ok(ordered
        .into_iter()
        .map(|(_, rule, pseudo_kind)| (rule, pseudo_kind))
        .collect())
}

impl StyleEngine {
    pub(crate) fn rule_source(&self, rule: RuleID) -> Option<RuleSource> {
        let target = self.rules.native_target(rule)?;
        Some(RuleSource {
            identity: target.identity.get(),
            sheet_identity: target.source_identity,
            origin: self.rules.sheet_origin(self.rules.rule_sheet(rule)),
            declarations: self.current_rule_block(rule)?,
        })
    }

    /// The rules matching each of `nodes` in cascade order, or none for one that could not be matched, with the index
    /// of the engine where it is live, or one built from the document's rules as a cold pass builds it where it is not.
    /// User agent rules are among them where `include_user_agent` is set.
    pub(crate) fn matched_rules(
        &self,
        nodes: &[StyleNodeID],
        include_user_agent: bool,
    ) -> Vec<Option<Vec<MatchedRule>>> {
        let state = &self.retained;
        let cold;
        let index: &RuleIndex = match state.live_style.as_deref() {
            Some(live) => live.index(),
            None => {
                cold = RuleIndex::build(&state.rules, state.process_rule_indexes());
                &cold
            }
        };
        let mut matcher = Matcher::new(index, state);
        nodes
            .iter()
            .map(|&node| {
                let rules = matched_rules(state, index, &mut matcher, node, include_user_agent).ok()?;
                Some(
                    rules
                        .into_iter()
                        .map(|(rule, pseudo_kind)| MatchedRule {
                            rule,
                            pseudo_element: (pseudo_kind != u8::MAX).then_some(pseudo_kind),
                        })
                        .collect(),
                )
            })
            .collect()
    }
}
