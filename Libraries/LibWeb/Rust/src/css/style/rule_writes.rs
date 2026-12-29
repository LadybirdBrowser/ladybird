/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The writes the host makes of its document's style sheets to the style engine. The host compiles a sheet's rules
//! itself and writes them, named by their native identities, which the engine resolves to rules of its own as it
//! applies the writes: where the frame is here, as the host makes them, and beside a frame in flight, once it is taken
//! in. The host numbers the sheets and keeps which rules it published to each, so a write to a sheet never asks the
//! engine anything.

use super::StyleEngine;
use super::bridge::{
    BoundScopeChain, FfiCascadeOrigin, intern_native_text, publish_style_rule, publish_style_rule_selectors,
};
use super::pipeline::rule_store::{CascadeLayerID, RuleDeclarations, RuleID, RuleKind, SheetID};
use super::tree::TreeScopeID;
use crate::css::container_conditions::ContainerConditionsData;
use crate::css::declaration_block::SharedDeclarationBlock;
use crate::css::selector::SelectorListRef;
use crate::css::selector_parser::RustParsedSelectorList;
use crate::css::style_sheet::NativeStyleSheet;
use crate::fast_hash::FastMap;
use std::cell::RefCell;
use std::sync::Arc;

/// How many native identities share one word of a sheet's table: a parsed sheet numbers its rules in one range.
const IDENTITIES_PER_WORD: u64 = u128::BITS as u64;

/// The rules the host published to each sheet of its document's style engine, by native identity, which the host
/// reads where it would otherwise ask the engine which of a sheet's rules it has. The engine numbers its sheets in the
/// order they are added and never reuses a number, so the host numbers them as it adds them.
#[derive(Default)]
pub(crate) struct PublishedRules {
    /// The identities each sheet holds, by the sheet's number less one, as one bit per identity.
    sheets: RefCell<Vec<FastMap<u64, u128>>>,
}

impl PublishedRules {
    /// Numbers the next sheet the host adds, as the boundary does: one more than the engine's own number.
    pub(crate) fn mint_sheet(&self) -> u32 {
        let mut sheets = self.sheets.borrow_mut();
        sheets.push(FastMap::default());
        u32::try_from(sheets.len()).expect("sheet identity space exhausted")
    }

    /// Whether the host published the rule `identity` to the sheet `sheet`.
    pub(crate) fn contains(&self, sheet: u32, identity: u64) -> bool {
        let sheets = self.sheets.borrow();
        sheet
            .checked_sub(1)
            .and_then(|index| sheets.get(index as usize))
            .and_then(|words| words.get(&(identity / IDENTITIES_PER_WORD)))
            .is_some_and(|word| word & bit(identity) != 0)
    }

    /// Notes that the host published the rule `identity` to the sheet `sheet`.
    pub(crate) fn insert(&self, sheet: u32, identity: u64) {
        let mut sheets = self.sheets.borrow_mut();
        *sheets[sheet as usize - 1]
            .entry(identity / IDENTITIES_PER_WORD)
            .or_default() |= bit(identity);
    }

    /// Takes the rule `identity` out of the sheet `sheet`, answering whether the host had published it there.
    pub(crate) fn remove(&self, sheet: u32, identity: u64) -> bool {
        let mut sheets = self.sheets.borrow_mut();
        let Some(words) = sheet.checked_sub(1).and_then(|index| sheets.get_mut(index as usize)) else {
            return false;
        };
        let key = identity / IDENTITIES_PER_WORD;
        let Some(word) = words.get_mut(&key) else {
            return false;
        };
        let held = *word & bit(identity) != 0;
        *word &= !bit(identity);
        if *word == 0 {
            words.remove(&key);
        }
        held
    }

    /// Forgets every rule of the sheet `sheet`, whose rules the engine is to replace.
    pub(crate) fn forget(&self, sheet: u32) {
        let mut sheets = self.sheets.borrow_mut();
        if let Some(words) = sheet.checked_sub(1).and_then(|index| sheets.get_mut(index as usize)) {
            *words = FastMap::default();
        }
    }

    /// The identity of the first rule after the subtree of the rule `identity` in `native`, the native sheet whose
    /// rules the host publishes to the sheet `sheet`, that the host published there, or 0 for none.
    pub(crate) fn successor(&self, sheet: u32, native: &NativeStyleSheet, identity: u64) -> u64 {
        crate::css::rule::mutation::successor(native, identity, |identity| self.contains(sheet, identity))
    }
}

fn bit(identity: u64) -> u128 {
    1 << (identity % IDENTITIES_PER_WORD)
}

/// A style rule's bound selectors and the scopes it is inside.
pub(crate) struct BoundSelectors {
    pub(crate) selectors: RustParsedSelectorList,
    pub(crate) scope: Arc<BoundScopeChain>,
}

/// What a compiled rule is to the engine.
pub(crate) enum CompiledRuleKind {
    /// A style rule, or nested declarations, which matches elements.
    Style {
        selectors: BoundSelectors,
        gated_by_container_query: bool,
    },
    /// A rule found by the name it declares: `@property` or `@keyframes`.
    Named { kind: RuleKind, name: Box<[u16]> },
    /// A rule that neither matches nor is found by name: `@font-feature-values`, `@counter-style` or `@function`.
    NonMatching(RuleKind),
}

/// One rule the host compiled, as owned data the engine publishes.
pub(crate) struct CompiledRule {
    pub(crate) identity: u64,
    pub(crate) kind: CompiledRuleKind,
    pub(crate) declarations: Option<SharedDeclarationBlock>,
    /// The native sheet the rule comes from, which may be a sheet the rule's sheet imports.
    pub(crate) source_identity: u64,
    pub(crate) conditions_hold: bool,
    /// Whether the rule cascades in the named layer `layer_name`.
    pub(crate) in_a_layer: bool,
    pub(crate) layer_name: Arc<[u16]>,
    /// The container conditions the rule is inside, innermost first.
    pub(crate) containers: Box<[Arc<ContainerConditionsData>]>,
    /// Whether the rule is a style rule inside `@starting-style`.
    pub(crate) in_starting_style: bool,
}

impl CompiledRule {
    fn publish(self, engine: &mut StyleEngine, sheet: u32, before: u32) {
        let place = sheet
            .checked_sub(1)
            .map(|sheet| (SheetID(sheet), before.checked_sub(1).map(RuleID)));
        let rule = match &self.kind {
            CompiledRuleKind::Style { selectors, .. } => {
                let id = publish_style_rule(engine, sheet, before, &selectors.selectors.selectors, &selectors.scope);
                let rule = id.checked_sub(1).map(RuleID);
                if let (Some(rule), Some(declarations)) = (rule, &self.declarations) {
                    engine.publish_block_declarations(rule, declarations);
                }
                rule
            }
            CompiledRuleKind::Named { kind, name } => {
                let name = intern_native_text(engine, name);
                place.map(|(sheet, before)| match kind {
                    RuleKind::Property => engine.add_property_rule(sheet, before, name),
                    RuleKind::Keyframes => engine.add_keyframes_rule(sheet, before, name),
                    _ => unreachable!("only @property and @keyframes rules are found by name"),
                })
            }
            CompiledRuleKind::NonMatching(kind) => {
                assert!(
                    matches!(
                        kind,
                        RuleKind::FontFeatureValues | RuleKind::CounterStyle | RuleKind::Function
                    ),
                    "only rules of a non-matching kind are published without a name"
                );
                place.map(|(sheet, before)| engine.add_non_matching_rule(sheet, before, *kind))
            }
        };
        let Some(rule) = rule else {
            return;
        };
        if matches!(
            self.kind,
            CompiledRuleKind::Style {
                gated_by_container_query: true,
                ..
            }
        ) {
            engine.set_rule_gated_by_container_query(rule);
        }
        if !self.conditions_hold {
            engine.set_rule_conditions_hold(rule, false);
        }
        if self.in_a_layer {
            let is_user_rule = sheet
                .checked_sub(1)
                .is_some_and(|sheet| engine.rules.sheet_origin(SheetID(sheet)) == super::CascadeOrigin::User);
            let layer = match is_user_rule {
                true => intern_native_text(engine, &crate::css::style_sheet::user_layer_name(&self.layer_name)),
                false => intern_native_text(engine, &self.layer_name),
            }
            .0;
            engine.set_rule_layer(rule, CascadeLayerID(layer));
        }
        engine.register_native_rule(
            rule,
            self.identity,
            self.source_identity,
            self.layer_name,
            self.containers,
            self.in_starting_style,
        );
    }
}

/// A write to a document's style sheets, which the engine applies in the order the host made it.
pub(crate) enum RuleWrite {
    /// Replaces all text selectors, dropping the cached answers even when the sheet keeps some of its rules.
    TextSelectors(Vec<SelectorListRef>),
    /// The engine adds the sheet the host numbered `sheet`, which cascades in `origin`.
    AddSheet { sheet: u32, origin: FfiCascadeOrigin },
    /// The engine adds the sheet the host numbered `sheet`, which stands for the user agent sheet the process published
    /// from the native sheet `source_identity`.
    AddUserAgentSheet { sheet: u32, source_identity: u64 },
    /// The engine begins to replace the rules of `sheet`, keeping the identities of those the replacement keeps.
    BeginSheetRulesReplacement(u32),
    /// Rules the host compiled into `sheet`, in order, ahead of the rule `before` names, or at the sheet's end.
    PublishRules {
        sheet: u32,
        before: u64,
        rules: Vec<CompiledRule>,
    },
    /// A style rule keeps its place and its declarations, and selects what `selectors` select.
    ReplaceSelectors { identity: u64, selectors: BoundSelectors },
    /// Rules leave the engine, in the order the host removed them.
    RemoveRules(Box<[u64]>),
    /// The rule `identity` declares `declarations`.
    RuleDeclarations {
        identity: u64,
        declarations: Option<SharedDeclarationBlock>,
    },
    /// Whether the conditions of each rule hold.
    RuleConditions(Box<[(u64, bool)]>),
    /// The order of the cascade layers of a tree scope, by qualified name, the unnamed outer layer as an empty one.
    LayerOrder { tree_scope: u32, names: Vec<Vec<u16>> },
}

impl RuleWrite {
    /// Whether the engine's selectors may ask more than `known` once the engine has applied the write, where they ask
    /// `known` before it. Only a write that publishes selectors adds to what they ask.
    pub(crate) fn may_ask_more_of_selectors_than(
        &self,
        known: &super::selector_analysis::KnownSelectorAsks<'_>,
    ) -> bool {
        let asks_more = |selectors: &BoundSelectors| {
            !super::selector_analysis::SelectorSummary::of(selectors.selectors.selectors.view(), Some(&selectors.scope))
                .asks_no_more_than(known)
        };
        match self {
            Self::PublishRules { rules, .. } => rules
                .iter()
                .any(|rule| matches!(&rule.kind, CompiledRuleKind::Style { selectors, .. } if asks_more(selectors))),
            Self::ReplaceSelectors { selectors, .. } => asks_more(selectors),
            // NB: The selectors of a user agent sheet are summed up where the process published it.
            Self::AddUserAgentSheet { .. } => true,
            Self::TextSelectors(_)
            | Self::AddSheet { .. }
            | Self::BeginSheetRulesReplacement(_)
            | Self::RemoveRules(_)
            | Self::RuleDeclarations { .. }
            | Self::RuleConditions(_)
            | Self::LayerOrder { .. } => false,
        }
    }

    pub(crate) fn apply(self, engine: &mut StyleEngine) {
        match self {
            Self::TextSelectors(lists) => {
                engine.retained.projection.texts = super::text_selectors::TextSelectors::new(lists);
                engine.host.element_inputs.restyle_everything();
            }
            Self::AddSheet { sheet, origin } => {
                let added = engine.add_sheet(origin.decode());
                assert_eq!(added.0 + 1, sheet, "the engine numbers a sheet as its host did");
            }
            Self::AddUserAgentSheet { sheet, source_identity } => {
                let added = engine.add_user_agent_sheet(source_identity);
                assert_eq!(added.0 + 1, sheet, "the engine numbers a sheet as its host did");
            }
            Self::BeginSheetRulesReplacement(sheet) => {
                if let Some(sheet) = sheet.checked_sub(1) {
                    engine.begin_sheet_rules_replacement(SheetID(sheet));
                }
            }
            Self::PublishRules { sheet, before, rules } => {
                let before = rule_number(engine, before);
                for rule in rules {
                    rule.publish(engine, sheet, before);
                }
            }
            Self::ReplaceSelectors { identity, selectors } => {
                let rule = rule_number(engine, identity);
                publish_style_rule_selectors(engine, rule, &selectors.selectors.selectors, &selectors.scope);
            }
            Self::RemoveRules(identities) => {
                for identity in identities {
                    if let Some(rule) = engine.native_rule_id(identity) {
                        engine.remove_style_rule(rule);
                    }
                }
            }
            Self::RuleDeclarations { identity, declarations } => {
                if let Some(rule) = engine.native_rule_id(identity) {
                    publish_native_rule_declarations(engine, declarations, rule);
                }
            }
            Self::RuleConditions(conditions) => {
                for (identity, holds) in conditions {
                    if let Some(rule) = engine.native_rule_id(identity) {
                        engine.set_rule_conditions_hold(rule, holds);
                    }
                }
            }
            Self::LayerOrder { tree_scope, names } => {
                let layers: Vec<_> = names
                    .iter()
                    .map(|name| {
                        CascadeLayerID(if name.is_empty() {
                            0
                        } else {
                            intern_native_text(engine, name).0
                        })
                    })
                    .collect();
                engine.set_layer_order(TreeScopeID(tree_scope), &layers);
            }
        }
    }
}

/// The engine's number of the rule the native identity `identity` names, as the boundary numbers it, or 0 for none.
fn rule_number(engine: &StyleEngine, identity: u64) -> u32 {
    engine.native_rule_id(identity).map_or(0, |rule| rule.0 + 1)
}

/// Publishes `declarations` as what the engine's rule `rule` declares.
pub(crate) fn publish_native_rule_declarations(
    engine: &mut StyleEngine,
    declarations: Option<SharedDeclarationBlock>,
    rule: RuleID,
) {
    let version = engine.next_declaration_block_version();
    engine.record_rule_declarations_changed(rule, version);
    match &declarations {
        Some(declarations) => {
            engine.publish_block_declarations(rule, declarations);
        }
        None => engine.stage_rule_declarations(rule, RuleDeclarations::default()),
    }
}

/// Adds a sheet to the document's style engine, which cascades in `origin`, and answers the number the host gave it.
pub(crate) fn add_sheet(host: &crate::render_state::DocumentHost, origin: FfiCascadeOrigin) -> u32 {
    let sheet = host.published_rules().mint_sheet();
    host.write_rules(RuleWrite::AddSheet { sheet, origin });
    sheet
}

/// Publishes `rules`, compiled from the native user agent sheet `source`, as the process's. Each rule's
/// conditions are its document's, which the document notes where they do not hold.
pub(crate) fn publish_user_agent_sheet(source: &NativeStyleSheet, rules: Vec<CompiledRule>) {
    crate::render_state::process_style().publish_user_agent_sheet(source.identity(), |engine, sheet| {
        if rules.iter().any(|rule| rule.in_a_layer) {
            assert!(
                !engine.rules.layer_order_is_initialized(TreeScopeID::DOCUMENT),
                "only one user agent sheet defines the layer order"
            );
            RuleWrite::LayerOrder {
                tree_scope: TreeScopeID::DOCUMENT.0,
                names: crate::css::style_sheet::cascade_layer_order([source]),
            }
            .apply(engine);
        }
        for mut rule in rules {
            rule.conditions_hold = true;
            rule.publish(engine, sheet.0 + 1, 0);
        }
    });
}

/// Adds a sheet to the document's style engine standing for the user agent sheet the process published from the native
/// sheet `source_identity`, and answers the number the host gave it.
pub(crate) fn add_user_agent_sheet(host: &crate::render_state::DocumentHost, source_identity: u64) -> u32 {
    let sheet = host.published_rules().mint_sheet();
    host.write_rules(RuleWrite::AddUserAgentSheet { sheet, source_identity });
    sheet
}

/// Has the render owner apply the rule writes the host queued now, beside the host's task rather than in its next job.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_stream_rule_writes(host: &crate::render_state::DocumentHost) {
    host.stream_writes_now();
}

/// Begins to replace the rules of the sheet `sheet`, whose rules the host compiles again, or none.
pub(crate) fn begin_sheet_rules_replacement(host: &crate::render_state::DocumentHost, sheet: u32) {
    host.published_rules().forget(sheet);
    host.write_rules(RuleWrite::BeginSheetRulesReplacement(sheet));
}
