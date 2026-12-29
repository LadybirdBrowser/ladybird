/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What an element's cascade comes to below its author styles, where a `revert` in a keyframe rolls back to.

use super::super::cascade::Rollback;
use super::super::*;
use super::cascade::{Cascade, CascadeBelow};
use super::compute::{CascadeBelow as _, expanded_longhand_value, logical_counterpart, written_shorthand_of_pending};
use super::matching::Matcher;
use super::rules::{ELEMENT_PSEUDO_KIND, RuleIndex};
use crate::css::computed_longhand_table::NATIVE_APPEARANCE_DISABLED;
use crate::css::property_metadata::property_id as prop;
use crate::css::style_compute::keyword;
use crate::css::style_value::{RetainedStyleValueData, StyleValueData};

/// The cascade of an element or one of its pseudo-elements, to roll back past its author styles.
pub(crate) struct CascadeBelowAuthorStyles<'a> {
    state: &'a RetainedState,
    node: StyleNodeID,
    cascade: Cascade,
    has_native_appearance: bool,
    writing_mode: u8,
    direction: u8,
}

impl StyleEngine {
    /// The cascade of `node`, or of its pseudo-element of the kind `pseudo`, whose computed longhands are `longhands`.
    pub(crate) fn cascade_below_author_styles(
        &self,
        node: StyleNodeID,
        pseudo: Option<u8>,
        longhands: ViewLonghands<'_>,
    ) -> CascadeBelowAuthorStyles<'_> {
        let state = &self.retained;
        let cold;
        let index: &RuleIndex = match state.live_style.as_deref() {
            Some(live) => live.index(),
            None => {
                cold = RuleIndex::build(&state.rules, state.process_rule_indexes());
                &cold
            }
        };
        let mut matches =
            super::matched_rules::matches_of(state, &mut Matcher::new(index, state), node).unwrap_or_default();
        matches.retain(|matched| {
            let Some(gate) = index.gate_of_entry(matched.entry) else {
                return true;
            };
            let gate = index.gate(gate);
            !gate.in_starting_style
                && state
                    .container_conditions_verdict(&gate.containers, node, matched.pseudo_kind != ELEMENT_PSEUDO_KIND)
                    .is_some_and(|verdict| verdict.matches)
        });
        let mut cascade = Cascade::new();
        let target = super::PseudoElementTarget::of_kind(pseudo.unwrap_or(ELEMENT_PSEUDO_KIND));
        // NB: Match rules on the host, but include the UA's inline style on the element backing the pseudo-element.
        let node = if let Some(kind) = pseudo
            && let Some(backing) = state.backing_elements(node, 1 << kind).next()
        {
            cascade.cascade_backing_element(state, index, backing, &matches, target, false);
            backing
        } else {
            cascade.cascade_pseudo_element(state, index, node, &matches, target);
            node
        };

        let is_select = pseudo.is_none()
            && state.element_construction_facts(node) & bridge::element_construction_fact::IS_HTML_SELECT_ELEMENT != 0;
        // NB: Only a select loses its native appearance to what the author declares.
        let has_native_appearance = !matches!(
            longhands.value(prop::APPEARANCE),
            None | Some(StyleValueData::Keyword { keyword: keyword::NONE })
        ) && !(is_select && longhands.dependency_flags() & NATIVE_APPEARANCE_DISABLED != 0);
        let (writing_mode, direction) = longhands.flow();
        CascadeBelowAuthorStyles {
            state,
            node,
            cascade,
            has_native_appearance,
            writing_mode,
            direction,
        }
    }
}

impl CascadeBelowAuthorStyles<'_> {
    /// https://drafts.csswg.org/css-cascade-5/#default
    /// What the user and user agent style sheets declare for the longhand `property`, substituted by `substitute`, with
    /// the longhand they declare it for, which can be its logical counterpart. None where the property is as if
    /// undeclared.
    pub(crate) fn declared_value(
        &self,
        property: u16,
        substitute: &dyn Fn(u16, &RetainedStyleValueData) -> RetainedStyleValueData,
    ) -> Option<(u16, RetainedStyleValueData)> {
        let below = CascadeBelow {
            cascade: &self.cascade,
            state: self.state,
            node: self.node,
        };
        let counterpart = logical_counterpart(property, self.writing_mode, self.direction);
        // NB: A `revert` of the author origin rolls back past the same declarations wherever it is.
        let author = CascadePriority::new(PriorityInputs {
            origin: CascadeOrigin::Author,
            important: false,
            context_depth: 0,
            element_attachment: ElementAttachment::Rule,
            layer_rank: 0,
            specificity: Specificity::default(),
            scope_proximity: 0,
            sheet_rank: 0,
            rule_rank: 0,
        });
        let mut reverted = Rollback::default();
        reverted.exclude(author, CascadeOperator::Revert);
        loop {
            let (priority, winner) = below.winner_below(property, counterpart, &mut reverted)?;
            if !self.has_native_appearance && below.native_appearance_sources().contains(&winner.source) {
                reverted.exclude(priority, CascadeOperator::RevertLayer);
                continue;
            }
            let declarations = match winner.source {
                WinnerSource::Rule(rule) => self.state.rules.declarations_of(rule),
                WinnerSource::Element(kind) => self.state.element_declarations.declarations(self.node, kind)?,
            };
            let written = declarations.written(winner.index);
            let value = match written.data() {
                StyleValueData::PendingSubstitution {
                    original_shorthand,
                    original_shorthand_value,
                } => {
                    let (shorthand, written) =
                        written_shorthand_of_pending(*original_shorthand, original_shorthand_value);
                    let value = substitute(shorthand, written);
                    if matches!(value.data(), StyleValueData::GuaranteedInvalid) {
                        return None;
                    }
                    expanded_longhand_value(shorthand, winner.property, &value)?
                }
                StyleValueData::Unresolved { .. } => substitute(winner.property, written),
                _ => written.clone(),
            };
            match crate::css::declaration_block::declaration_operator(value.data()) {
                operator @ (CascadeOperator::Revert | CascadeOperator::RevertLayer | CascadeOperator::RevertRule) => {
                    reverted.exclude(priority, operator);
                }
                // https://drafts.csswg.org/css-values-5/#invalid-at-computed-value-time
                _ if matches!(value.data(), StyleValueData::GuaranteedInvalid) => return None,
                _ => return Some((winner.property, value)),
            }
        }
    }
}
