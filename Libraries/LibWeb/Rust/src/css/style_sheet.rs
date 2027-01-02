/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::css::container_conditions::ContainerConditionsData;
use crate::css::media_features::{FfiViewportSize, MediaFeatureEnvironment};
use crate::css::media_list::MediaList;
use crate::css::parser::query_parser::MediaEnvironment;
use crate::css::rule::read::RuleRef;
use crate::css::rule::{FfiRuleTraversalOrder, NativeRule, NativeRuleList, NativeRuleType};
use crate::css::static_data::UserAgentStyleSheetKind;
use crate::css::style::non_author_sheets::user_agent_sheet;
use crate::css::style::scope_sheets::ScopeSheet;
use crate::css::style::shared_sheets::SharedCompiledSheet;
use crate::css::style::sheet_imports::{CssomObject, ImportState, StyleSheetImport};
use crate::css::style::sheet_owners::SheetEngineState;
use crate::dom::page_snapshot::saved_style_element::SavedStyleSheet;
use crate::dom::trace::InterfaceObjectRef;
use crate::fast_hash::FastMap;
use crate::heap_size::map_bytes;
use ak::Utf16String;
use libsnapshot_rust::{SnapshotFlags, SnapshotInParts};
use liburl_rust::Url;
use liburl_rust::url::ExcludeFragment;
use libwebcommon_rust::referrer_policy::ReferrerPolicy;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::ControlFlow;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_SHEET_IDENTITY: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, SnapshotFlags)]
#[repr(u8)]
pub enum NativeStyleSheetFlag {
    #[snapshot(in_part = SavedStyleSheet::is_disabled)]
    Disabled = 1,
    #[snapshot(refused = "an alternative style sheet")]
    Alternate = 2,
    #[snapshot(made_again = "as the document gets its style sheets")]
    OriginClean = 4,
    #[snapshot(refused = "a constructed style sheet")]
    Constructed = 8,
    #[snapshot(refused = "a constructed style sheet")]
    DisallowModification = 16,
    /// Whether the sheet was injected into its document from outside of it, as by a WebExtension.
    #[snapshot(refused = "a style sheet of an extension")]
    Injected = 32,
    /// Whether the injected sheet holds the rules that DevTools added to its document or shadow root.
    #[snapshot(refused = "a style sheet of DevTools")]
    Inspector = 64,
}

/// Where a style sheet came from.
#[derive(Default, SnapshotInParts)]
pub struct StyleSheetSource {
    /// https://drafts.csswg.org/cssom/#concept-css-style-sheet-location
    #[snapshot(refused = "a style sheet that was loaded")]
    pub location: Option<Url>,
    /// https://drafts.csswg.org/cssom/#concept-css-style-sheet-stylesheet-base-url
    #[snapshot(refused = "a style sheet that was loaded")]
    pub base_url: Option<Url>,
    /// The URL the import that loaded this sheet requested, before any redirect.
    #[snapshot(refused = "a style sheet that was loaded")]
    pub requested_url: Option<Url>,
    /// AD-HOC: The referrer policy of the response that this style sheet was fetched from, or none if it was not
    ///         fetched.
    #[snapshot(refused = "a style sheet that was loaded")]
    pub fetched_referrer_policy: Option<ReferrerPolicy>,
}

impl StyleSheetSource {
    /// https://drafts.csswg.org/cssom/#dom-stylesheet-href
    pub fn href(&self) -> Option<Utf16String> {
        self.location
            .as_ref()
            .map(|url| Utf16String::from_ascii(url.as_str().as_bytes()))
    }

    /// The style resource base URL of a sheet from here, unless that is the API base URL of its environment.
    pub fn own_base_url(&self) -> Option<&Url> {
        self.base_url.as_ref().or(self.location.as_ref())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum NativeStyleSheetMediaState {
    Unevaluated,
    NotMatched,
    Matched,
}

#[derive(Default)]
pub(crate) struct NativeStyleSheetMediaEvaluation {
    pub sheet_changed: bool,
    pub any_changed: bool,
    pub style_cache_inputs_changed: bool,
    pub layer_order_inputs_changed: bool,
    pub font_rule_inputs_changed: bool,
}

/// The results of evaluating one sheet and its imports in one document.
#[derive(Default)]
pub struct NativeMediaEvaluationState {
    sheet: Option<bool>,
    imports: FastMap<u64, bool>,
    rules: FastMap<u64, bool>,
}

pub(crate) enum RuleSheet<'a> {
    Own(&'a NativeStyleSheet),
    Shared(Rc<SharedCompiledSheet>),
}

impl std::ops::Deref for RuleSheet<'_> {
    type Target = NativeStyleSheet;

    fn deref(&self) -> &NativeStyleSheet {
        match self {
            Self::Own(sheet) => sheet,
            Self::Shared(shared) => shared.contents(),
        }
    }
}

// Document-local state. The rule and media owners retain their immutable parsed data separately,
// so CSSOM edits detach that data without changing another sheet or the worker's parsed result.
#[derive(SnapshotInParts)]
pub struct NativeStyleSheet {
    #[snapshot(in_parts)]
    pub(crate) engine: SheetEngineState,
    #[snapshot(made_again = "tells the sheets of one process from each other")]
    identity: u64,
    #[snapshot(made_again = "from the text of its element, see saved_style_element.rs")]
    rules: Rc<NativeRuleList>,
    #[snapshot(made_again = "from the media attribute of its element, which only an object of CSSOM can depart from")]
    media: MediaList,
    #[snapshot(in_parts)]
    source: StyleSheetSource,
    #[snapshot(refused = "an @import rule")]
    imports: RefCell<FastMap<u64, Rc<NativeStyleSheet>>>,
    #[snapshot(made_again = "as style runs again")]
    shared_compiled: Cell<Option<Rc<SharedCompiledSheet>>>,
    /// The position of each owner in the list of them, by its compressed pointer, once the sheet has many owners.
    #[snapshot(made_again = "as the document gets its style sheets")]
    pub(crate) owner_positions: Cell<Option<Box<FastMap<u32, u32>>>>,
    /// How many ScopeSheets hold the sheet. Once the last of them let go of it, it forgets its documents.
    #[snapshot(made_again = "as the document gets its style sheets")]
    holders: Cell<u32>,
    #[snapshot(refused = "an @import rule")]
    pub(crate) imports_by_rule: RefCell<FastMap<u64, StyleSheetImport>>,
    /// https://drafts.csswg.org/cssom/#concept-css-style-sheet-owner-css-rule
    #[snapshot(made_again = "a sheet with imports refuses the page")]
    pub(crate) owner_import: Cell<Weak<ImportState>>,
    #[snapshot(refused = "a CSSStyleSheet object")]
    pub(crate) cssom_sheet: CssomObject,
    /// The sheet whose loaded import rule imports this one.
    #[snapshot(made_again = "a sheet with imports refuses the page")]
    parent: Cell<Weak<NativeStyleSheet>>,
    #[snapshot(flags = NativeStyleSheetFlag)]
    flags: Cell<u8>,
    /// What someone changed in DevTools, by the identity of the rule.
    #[snapshot(refused = "a style sheet that DevTools edited")]
    edited_rules: RefCell<Option<Box<FastMap<u64, EditedRule>>>>,
    #[snapshot(made_again = "as style runs again")]
    media_state: Cell<NativeStyleSheetMediaState>,
    /// What the media queries of the sheet held when they were last evaluated in each document, by the liveness token
    /// of the document's sheet inputs.
    #[snapshot(made_again = "as style runs again")]
    document_media_states: Cell<Vec<(Weak<()>, NativeMediaEvaluationState)>>,
}

/// What someone changed of a rule in DevTools.
#[derive(Clone, Default)]
pub struct EditedRule {
    /// Where a style rule starts in the text of its sheet, if it was parsed from that.
    pub(crate) position: Option<(u32, u32)>,
    pub selector: Option<Utf16String>,
    /// The text of the declarations. It has what the rule does not keep of it, such as comments.
    pub text: Option<Utf16String>,
}

impl NativeStyleSheet {
    /// The sheet that the pointer points to, which keeps its reference.
    ///
    /// # Safety
    ///
    /// `sheet` must point to a live sheet that an `Rc` owns.
    pub unsafe fn retained_from_raw(sheet: *const Self) -> Rc<Self> {
        // SAFETY: The caller passes a pointer into a live Rc.
        unsafe {
            Rc::increment_strong_count(sheet);
            Rc::from_raw(sheet)
        }
    }

    pub(crate) fn retained(&self) -> Rc<Self> {
        // SAFETY: Every native sheet is made by NativeStyleSheet::new(), so an Rc owns it.
        unsafe { Self::retained_from_raw(self) }
    }

    pub fn flag(&self, flag: NativeStyleSheetFlag) -> bool {
        self.flags.get() & flag as u8 != 0
    }

    pub fn set_flag(&self, flag: NativeStyleSheetFlag, value: bool) {
        let mask = flag as u8;
        self.flags.set(if value {
            self.flags.get() | mask
        } else {
            self.flags.get() & !mask
        });
    }

    pub fn source(&self) -> &StyleSheetSource {
        &self.source
    }

    pub(crate) fn edited_text_of_rule(&self, rule: u64) -> Option<Utf16String> {
        self.edited_rules.borrow().as_ref()?.get(&rule)?.text.clone()
    }

    pub(crate) fn edited_rules(&self) -> Vec<EditedRule> {
        let edited_rules = self.edited_rules.borrow();
        edited_rules.iter().flat_map(|rules| rules.values().cloned()).collect()
    }

    /// Forgets what DevTools changed, as the rules come from another text now.
    pub fn forget_edited_rules(&self) {
        self.edited_rules.take();
    }

    /// Remembers that DevTools changed `rule`, a rule of this sheet.
    pub fn edit_rule(&self, rule: &NativeRule, edit: impl FnOnce(&mut EditedRule)) {
        let mut edited_rules = self.edited_rules.borrow_mut();
        let edited_rule = edited_rules
            .get_or_insert_default()
            .entry(rule.cssom_identity())
            .or_default();
        if rule.cssom_type() == NativeRuleType::Style {
            edited_rule.position = self.rules.position_in_source_text(rule);
        }
        edit(edited_rule);
    }

    pub(crate) fn media_state(&self) -> NativeStyleSheetMediaState {
        self.media_state.get()
    }

    pub(crate) fn reset_media_state(&self) {
        self.media_state.set(NativeStyleSheetMediaState::Unevaluated);
    }

    pub fn native_rules(&self) -> Rc<NativeRuleList> {
        self.rules.clone()
    }

    pub(crate) fn shared_compiled(&self) -> Option<Rc<SharedCompiledSheet>> {
        let shared = self.shared_compiled.take();
        self.shared_compiled.set(shared.clone());
        shared
    }

    pub(crate) fn set_shared_compiled(&self, shared: Option<Rc<SharedCompiledSheet>>) {
        self.shared_compiled.set(shared);
    }

    /// The sheet whose rules the document compiled for this one: the contents of the program it shares, or itself.
    pub(crate) fn rule_sheet(&self) -> RuleSheet<'_> {
        match self.shared_compiled() {
            Some(shared) => RuleSheet::Shared(shared),
            None => RuleSheet::Own(self),
        }
    }

    /// Attach a loaded sheet to the import rule `rule_identity` names, or remove the edge when
    /// the rule is detached. The imported sheet must not transitively import this one.
    pub(crate) fn set_import(&self, rule_identity: u64, imported: Option<Rc<NativeStyleSheet>>) {
        let removed = match imported {
            None => self.imports.borrow_mut().remove(&rule_identity),
            Some(imported) => {
                imported.parent.set(Rc::downgrade(&self.retained()));
                self.imports.borrow_mut().insert(rule_identity, imported);
                None
            }
        };
        if let Some(removed) = removed
            && removed
                .parent()
                .is_some_and(|parent| std::ptr::eq(Rc::as_ptr(&parent), self))
        {
            removed.parent.set(Weak::new());
        }
    }

    /// The sheet that imports this one, while something holds it.
    pub fn parent(&self) -> Option<Rc<Self>> {
        let parent = self.parent.take();
        self.parent.set(parent.clone());
        parent.upgrade().filter(|parent| parent.is_held())
    }

    /// Whether this sheet, or one that imports it, came from `url`, which its fragment does not tell apart.
    pub fn is_or_is_imported_by_a_sheet_from(&self, url: &Url) -> bool {
        let is_from_url = |source: &StyleSheetSource| {
            [&source.location, &source.base_url, &source.requested_url]
                .into_iter()
                .flatten()
                .any(|other| other.serialize(ExcludeFragment::Yes) == url.serialize(ExcludeFragment::Yes))
        };
        is_from_url(&self.source)
            || self
                .parent()
                .is_some_and(|parent| parent.is_or_is_imported_by_a_sheet_from(url))
    }

    pub fn identity(&self) -> u64 {
        self.identity
    }

    /// Calls `callback` with the sheet that imports this one, while something holds it.
    pub fn with_parent<R>(&self, callback: impl FnOnce(&NativeStyleSheet) -> R) -> Option<R> {
        self.parent().map(|parent| callback(&parent))
    }

    pub(crate) fn is_held(&self) -> bool {
        self.holders.get() > 0
    }

    pub(crate) fn hold(&self) {
        self.holders.set(self.holders.get() + 1);
    }

    pub(crate) fn let_go(&self) {
        let holders = self.holders.get() - 1;
        self.holders.set(holders);
        if holders == 0 {
            self.owner_positions.take();
            self.engine.release();
            drop(self.imports_by_rule.take());
        }
    }

    /// The CSSStyleSheet of the sheet, which `create` makes the first time.
    pub fn cssom_sheet(&self, create: impl FnOnce() -> InterfaceObjectRef) -> InterfaceObjectRef {
        self.cssom_sheet.get_or_create(create)
    }

    /// The bytes that the sheet takes on the heap, without its rules and the sheets it imports.
    pub fn external_memory_size(&self) -> usize {
        size_of::<Self>() + map_bytes(&self.imports_by_rule.borrow()) + self.owners_heap_bytes()
    }

    pub(crate) fn media(&self) -> &MediaList {
        &self.media
    }

    pub(crate) fn media_matches(&self) -> bool {
        self.media.matches()
    }

    pub(crate) fn rules(&self) -> &NativeRuleList {
        &self.rules
    }

    pub(crate) fn shared_rules(&self) -> &Rc<NativeRuleList> {
        &self.rules
    }

    pub(crate) fn imported_sheet(&self, identity: u64) -> Option<Rc<Self>> {
        self.imports.borrow().get(&identity).cloned()
    }

    /// https://drafts.csswg.org/cssom/#concept-css-style-sheet-disabled-flag
    fn enabled_imported_sheet(&self, identity: u64) -> Option<Rc<Self>> {
        self.imported_sheet(identity)
            .filter(|imported| !imported.flag(NativeStyleSheetFlag::Disabled))
    }

    /// The sheet that `rule`, an @import rule of this sheet, loaded.
    pub fn loaded_import(&self, rule: &NativeRule) -> Option<ScopeSheet> {
        self.imported_sheet(rule.cssom_identity())
            .map(|sheet| ScopeSheet::new(&sheet))
    }

    /// The media queries of the sheet, which a MediaList shares.
    pub fn media_list(&self) -> MediaList {
        self.media.clone()
    }

    /// Calls `visit` with each @import rule of the sheet and its index in the list of the rules.
    pub(crate) fn visit_import_rules(&self, visit: &mut dyn FnMut(usize, RuleRef<'_>)) {
        // "Any @import rules must precede all other valid at-rules and style rules in a style sheet (ignoring @charset
        // and @layer statement rules) and must not have any other valid at-rules or style rules between it and
        // previous @import rules, or else the @import rule is invalid."
        // https://drafts.csswg.org/css-cascade-5/#at-import
        // NB: The parser drops the invalid ones, and CSSOM inserts none.
        let mut index = 0;
        let _ = self.rules().visit_rules(&mut |rule| {
            match rule.rule_type() {
                NativeRuleType::Import => visit(index, rule),
                NativeRuleType::LayerStatement => {}
                _ => return ControlFlow::Break(()),
            }
            index += 1;
            ControlFlow::Continue(())
        });
    }

    /// The @import rules of the sheet, each by its index in the list of the rules and its identity.
    pub(crate) fn import_rules(&self) -> Vec<(usize, u64)> {
        let mut imports = Vec::new();
        self.visit_import_rules(&mut |index, rule| imports.push((index, rule.identity())));
        imports
    }

    /// Visit loaded sheets in the order of their @import rules.
    pub fn for_each_loaded_import(&self, mut callback: impl FnMut(&NativeStyleSheet)) {
        if self.imports.borrow().is_empty() {
            return;
        }
        for (_, identity) in self.import_rules() {
            if let Some(imported) = self.imported_sheet(identity) {
                callback(&imported);
            }
        }
    }

    /// An empty media list matches in every environment. If there are no media or import
    /// rules either, an initial or unchanged match needs only the document's baseline.
    pub(crate) fn match_without_media_queries(&self, document: &Rc<()>) -> bool {
        if self.media.length() != 0
            || self
                .rules
                .visit_media_holding_rules(&mut |_| ControlFlow::Break(()))
                .is_break()
        {
            return false;
        }
        self.with_document_media_state(document, |state| {
            // Let the ordinary evaluation handle changes, including rules removed by CSSOM.
            if !state.rules.is_empty() || !state.imports.is_empty() || state.sheet == Some(false) {
                return false;
            }
            state.sheet = Some(true);
            self.media_state.set(NativeStyleSheetMediaState::Matched);
            true
        })
    }

    pub(crate) fn evaluate_media_queries(
        &self,
        environment: MediaEnvironment<'_>,
        state: &mut NativeMediaEvaluationState,
        publish: &mut impl FnMut(u64, bool),
    ) -> NativeStyleSheetMediaEvaluation {
        self.evaluate_media(environment, state, publish, None)
    }

    pub(crate) fn evaluate_inserted_media(
        &self,
        environment: MediaEnvironment<'_>,
        state: &mut NativeMediaEvaluationState,
        rule: RuleRef<'_>,
    ) {
        if state.sheet == Some(true) {
            self.evaluate_media(environment, state, &mut |_, _| {}, Some(rule));
        }
    }

    pub(crate) fn forget_rule_media(&self, rule: RuleRef<'_>, detached_import: Option<&NativeStyleSheet>) {
        fn forget(
            state: &mut NativeMediaEvaluationState,
            sheet: &NativeStyleSheet,
            rule: RuleRef<'_>,
            detached: Option<&NativeStyleSheet>,
        ) {
            if rule.rule_type() == NativeRuleType::Media {
                state.rules.remove(&rule.identity());
            }
            if rule.rule_type() == NativeRuleType::Import {
                let loaded = sheet.imported_sheet(rule.identity());
                if let Some(child) = detached.or(loaded.as_deref()) {
                    state.imports.remove(&child.identity());
                    let _ = child.rules().visit_rules(&mut |rule| {
                        forget(state, child, rule, None);
                        ControlFlow::Continue(())
                    });
                }
            } else {
                let _ = rule.visit_children(&mut |child| {
                    forget(state, sheet, child, None);
                    ControlFlow::Continue(())
                });
            }
        }
        let mut states = self.document_media_states.take();
        for (_, state) in &mut states {
            forget(state, self, rule, detached_import);
        }
        self.document_media_states.set(states);
    }

    fn evaluate_media(
        &self,
        environment: MediaEnvironment<'_>,
        state: &mut NativeMediaEvaluationState,
        publish: &mut impl FnMut(u64, bool),
        inserted: Option<RuleRef<'_>>,
    ) -> NativeStyleSheetMediaEvaluation {
        fn note_changed(rule: RuleRef<'_>, result: &mut NativeStyleSheetMediaEvaluation) {
            result.style_cache_inputs_changed |= !matches!(
                rule.rule_type(),
                NativeRuleType::Style
                    | NativeRuleType::Media
                    | NativeRuleType::Supports
                    | NativeRuleType::Scope
                    | NativeRuleType::LayerBlock
                    | NativeRuleType::LayerStatement
                    | NativeRuleType::NestedDeclarations
                    | NativeRuleType::Namespace
                    | NativeRuleType::Page
                    | NativeRuleType::Margin
            );
            result.layer_order_inputs_changed |= matches!(
                rule.rule_type(),
                NativeRuleType::LayerBlock | NativeRuleType::LayerStatement | NativeRuleType::Import
            );
            result.font_rule_inputs_changed |= matches!(
                rule.rule_type(),
                NativeRuleType::FontFace
                    | NativeRuleType::FontFeatureValues
                    | NativeRuleType::FontPaletteValues
                    | NativeRuleType::Import
            );
            let _ = rule.visit_children(&mut |child| {
                note_changed(child, result);
                ControlFlow::Continue(())
            });
        }
        struct Evaluation<'a, 'b, F> {
            environment: MediaEnvironment<'a>,
            previous: NativeMediaEvaluationState,
            state: &'b mut NativeMediaEvaluationState,
            result: NativeStyleSheetMediaEvaluation,
            publish: &'b mut F,
        }
        impl<F: FnMut(u64, bool)> Evaluation<'_, '_, F> {
            fn sheet(&mut self, sheet: &NativeStyleSheet, conditions_hold: bool, ancestor_changed: bool) -> bool {
                let matches = sheet.media.evaluate(self.environment);
                sheet.media_state.set(if matches {
                    NativeStyleSheetMediaState::Matched
                } else {
                    NativeStyleSheetMediaState::NotMatched
                });
                // The first sheet is the one the state belongs to. Only imported sheets need
                // a lookup by identity. A new import counts as a change after the first evaluation.
                let changed = if self.state.sheet.is_none() {
                    self.state.sheet = Some(matches);
                    self.previous.sheet.is_some_and(|previous| previous != matches)
                } else {
                    self.state.imports.insert(sheet.identity(), matches);
                    self.previous
                        .imports
                        .get(&sheet.identity())
                        .map_or(self.previous.sheet.is_some(), |previous| *previous != matches)
                };
                self.result.any_changed |= changed;
                let mut visit = |rule: RuleRef<'_>| {
                    if matches {
                        self.rule(sheet, rule, conditions_hold, ancestor_changed || changed);
                    }
                    if changed {
                        note_changed(rule, &mut self.result);
                    }
                    ControlFlow::Continue(())
                };
                // Of a sheet whose own media holds as it did, only the rules that are or hold a `@media` or `@import`
                // rule evaluate anything.
                let _ = if changed {
                    sheet.rules.visit_rules(&mut visit)
                } else if matches {
                    sheet.rules.visit_media_holding_rules(&mut visit)
                } else {
                    ControlFlow::Continue(())
                };
                if changed && !ancestor_changed {
                    sheet.visit_conditions(self.environment, conditions_hold && matches, self.publish);
                }
                changed
            }

            fn rule(
                &mut self,
                sheet: &NativeStyleSheet,
                rule: RuleRef<'_>,
                conditions_hold: bool,
                ancestor_changed: bool,
            ) {
                let mut changed = false;
                let evaluate_children = match rule.rule_type() {
                    NativeRuleType::Media => {
                        let matches = rule.evaluate_media(self.environment);
                        self.state.rules.insert(rule.identity(), matches);
                        changed = self
                            .previous
                            .rules
                            .get(&rule.identity())
                            .is_some_and(|previous| *previous != matches);
                        self.result.any_changed |= changed;
                        matches
                    }
                    NativeRuleType::Supports => rule.condition_holds(self.environment),
                    NativeRuleType::Import => {
                        if let Some(imported) = sheet.imported_sheet(rule.identity()) {
                            let is_enabled = !imported.flag(NativeStyleSheetFlag::Disabled);
                            let conditions_hold = conditions_hold && rule.supports_hold() && is_enabled;
                            if self.sheet(&imported, conditions_hold, ancestor_changed) {
                                note_changed(rule, &mut self.result);
                            }
                        }
                        return;
                    }
                    NativeRuleType::Style
                    | NativeRuleType::Container
                    | NativeRuleType::Scope
                    | NativeRuleType::StartingStyle
                    | NativeRuleType::Function
                    | NativeRuleType::LayerBlock => true,
                    _ => false,
                };
                if evaluate_children {
                    let _ = rule.visit_children(&mut |child| {
                        self.rule(sheet, child, conditions_hold, ancestor_changed || changed);
                        ControlFlow::Continue(())
                    });
                }
                if changed {
                    let _ = rule.visit_children(&mut |child| {
                        note_changed(child, &mut self.result);
                        ControlFlow::Continue(())
                    });
                    if !ancestor_changed {
                        sheet.visit_rule_conditions(rule, self.environment, conditions_hold, self.publish);
                    }
                }
            }
        }
        // Invalidation baselines belong to the evaluating document. Condition publication can
        // temporarily evaluate a shared sheet in another document without changing its baseline.
        let mut evaluation = Evaluation {
            environment,
            previous: if inserted.is_some() {
                NativeMediaEvaluationState::default()
            } else {
                std::mem::take(state)
            },
            state,
            result: NativeStyleSheetMediaEvaluation::default(),
            publish,
        };
        if let Some(rule) = inserted {
            evaluation.rule(self, rule, true, false);
        } else {
            evaluation.result.sheet_changed = evaluation.sheet(self, true, false);
        }
        evaluation.result
    }

    pub(crate) fn visit_conditions(
        &self,
        environment: MediaEnvironment<'_>,
        conditions_hold: bool,
        visit_rule: &mut impl FnMut(u64, bool),
    ) {
        let _ = self.rules.visit_rules(&mut |rule| {
            self.visit_rule_conditions(rule, environment, conditions_hold, visit_rule);
            ControlFlow::Continue(())
        });
    }

    fn visit_rule_conditions(
        &self,
        rule: RuleRef<'_>,
        environment: MediaEnvironment<'_>,
        conditions_hold: bool,
        visit_rule: &mut impl FnMut(u64, bool),
    ) {
        visit_rule(rule.identity(), conditions_hold);
        let nested_conditions_hold = conditions_hold && rule.condition_holds(environment);
        if rule.rule_type() == NativeRuleType::Import {
            if let Some(imported) = self.imported_sheet(rule.identity()) {
                let is_enabled = !imported.flag(NativeStyleSheetFlag::Disabled);
                imported.visit_conditions(environment, nested_conditions_hold && is_enabled, visit_rule);
            }
        } else {
            let _ = rule.visit_children(&mut |child| {
                self.visit_rule_conditions(child, environment, nested_conditions_hold, visit_rule);
                ControlFlow::Continue(())
            });
        }
    }

    pub(crate) fn may_name_layers(&self) -> bool {
        // An import can introduce layers even without a layer name of its own. Once CSSOM
        // exposes or edits a rule, shared_contents() no longer vouches for the whole tree.
        self.rules
            .shared_contents()
            .is_none_or(|sheet| sheet.has_layer_or_import_rules)
    }

    pub(crate) fn visit_layer_names(&self, prefix: &mut Vec<u16>, visit_name: &mut impl FnMut(&[u16])) {
        fn append_name(prefix: &mut Vec<u16>, name: &[u16]) {
            if !prefix.is_empty() {
                prefix.push(u16::from(b'.'));
            }
            prefix.extend_from_slice(name);
        }
        fn visit(
            sheet: &NativeStyleSheet,
            rule: RuleRef<'_>,
            prefix: &mut Vec<u16>,
            visit_name: &mut impl FnMut(&[u16]),
        ) {
            if !rule.cached_condition_holds() {
                return;
            }
            let prefix_length = prefix.len();
            if rule.rule_type() == NativeRuleType::LayerStatement {
                for name in &rule.layer_names().unwrap().names {
                    append_name(prefix, name.units());
                    visit_name(prefix);
                    prefix.truncate(prefix_length);
                }
                return;
            }
            let name = rule.internal_layer_name();
            if let Some(name) = &name {
                append_name(prefix, name);
            }
            if rule.rule_type() == NativeRuleType::Import {
                if let Some(imported) = sheet.enabled_imported_sheet(rule.identity()) {
                    imported.visit_layer_names(prefix, visit_name);
                }
            } else if rule.rule_type() != NativeRuleType::Function {
                let _ = rule.visit_children(&mut |child| {
                    visit(sheet, child, prefix, visit_name);
                    ControlFlow::Continue(())
                });
            }
            if name.is_some() {
                // https://drafts.csswg.org/css-cascade-5/#at-import
                // The layer is added to the layer order even if the import fails to load the stylesheet, but is
                // subject to any import conditions (just as if declared by an @layer rule wrapped in the appropriate
                // conditional group rules).
                visit_name(prefix);
            }
            prefix.truncate(prefix_length);
        }
        if !self.may_name_layers() {
            return;
        }
        if self.media.matches() {
            let _ = self.rules.visit_rules(&mut |rule| {
                visit(self, rule, prefix, visit_name);
                ControlFlow::Continue(())
            });
        }
    }

    /// Visits the effective rules of the sheet, and those of each enabled sheet that it imports.
    pub(crate) fn visit_effective_rule_data(
        &self,
        order: FfiRuleTraversalOrder,
        prefix: &[u16],
        visit: &mut impl FnMut(RuleRef<'_>, &[u16], &[Arc<ContainerConditionsData>]),
    ) {
        if !self.media.matches() {
            return;
        }
        fn walk(
            sheet: &NativeStyleSheet,
            rule: RuleRef<'_>,
            order: FfiRuleTraversalOrder,
            prefix: &[u16],
            containers: &mut Vec<Arc<ContainerConditionsData>>,
            visit: &mut impl FnMut(RuleRef<'_>, &[u16], &[Arc<ContainerConditionsData>]),
        ) {
            use crate::css::rule::NativeRuleType;
            if order == FfiRuleTraversalOrder::Preorder {
                visit(rule, prefix, containers);
            }
            let name = rule.internal_layer_name().map(|name| {
                let mut qualified = prefix.to_vec();
                if !qualified.is_empty() {
                    qualified.push(u16::from(b'.'));
                }
                qualified.extend_from_slice(&name);
                qualified
            });
            let nested_prefix = name.as_deref().unwrap_or(prefix);
            if rule.rule_type() == NativeRuleType::Import {
                if let Some(imported) = sheet.enabled_imported_sheet(rule.identity()) {
                    imported.visit_effective_rule_data(order, nested_prefix, visit);
                }
            } else if !matches!(rule.rule_type(), NativeRuleType::Function | NativeRuleType::Keyframes)
                && rule.cached_condition_holds()
            {
                if let Some(container) = rule.container() {
                    containers.push(container.clone());
                }
                let _ = rule.visit_children(&mut |child| {
                    walk(sheet, child, order, nested_prefix, containers, visit);
                    std::ops::ControlFlow::Continue(())
                });
                if rule.container().is_some() {
                    containers.pop();
                }
            }
            if order == FfiRuleTraversalOrder::Postorder {
                visit(rule, prefix, containers);
            }
        }
        let mut containers = Vec::new();
        let _ = self.rules.visit_rules(&mut |rule| {
            walk(self, rule, order, prefix, &mut containers, visit);
            std::ops::ControlFlow::Continue(())
        });
    }

    pub(crate) fn new(rules: Rc<NativeRuleList>, media: MediaList) -> Rc<Self> {
        Self::with_source(rules, media, StyleSheetSource::default())
    }

    pub fn with_source(rules: Rc<NativeRuleList>, media: MediaList, source: StyleSheetSource) -> Rc<Self> {
        let identity = NEXT_SHEET_IDENTITY
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |value| value.checked_add(1))
            .expect("stylesheet identity overflow");
        Rc::new(Self {
            identity,
            rules,
            media,
            source,
            flags: Cell::new(NativeStyleSheetFlag::OriginClean as u8),
            edited_rules: RefCell::new(None),
            media_state: Cell::new(NativeStyleSheetMediaState::Unevaluated),
            imports: RefCell::default(),
            shared_compiled: Cell::new(None),
            engine: SheetEngineState::new(identity),
            owner_positions: Cell::new(None),
            holders: Cell::new(0),
            imports_by_rule: RefCell::default(),
            owner_import: Cell::new(Weak::new()),
            cssom_sheet: CssomObject::default(),
            parent: Cell::new(Weak::new()),
            document_media_states: Cell::new(Vec::new()),
        })
    }

    /// Calls `callback` with what the media queries of the sheet held when they were last evaluated in the document
    /// whose liveness token is `document`, and drops what they held in documents that died.
    pub(crate) fn with_document_media_state<R>(
        &self,
        document: &Rc<()>,
        callback: impl FnOnce(&mut NativeMediaEvaluationState) -> R,
    ) -> R {
        let mut states = self.document_media_states.take();
        states.retain(|(token, _)| token.strong_count() != 0);
        let index = match states
            .iter()
            .position(|(token, _)| std::ptr::eq(token.as_ptr(), Rc::as_ptr(document)))
        {
            Some(index) => index,
            None => {
                states.push((Rc::downgrade(document), NativeMediaEvaluationState::default()));
                states.len() - 1
            }
        };
        let result = callback(&mut states[index].1);
        self.document_media_states.set(states);
        result
    }
}

impl Drop for NativeStyleSheet {
    fn drop(&mut self) {
        // Import depth is independent of parser nesting limits. Release the graph iteratively
        // when the last owner goes away, leaving independently retained descendants alive.
        let mut pending: Vec<_> = self.imports.get_mut().drain().map(|(_, child)| child).collect();
        while let Some(child) = pending.pop() {
            if let Ok(mut child) = Rc::try_unwrap(child) {
                pending.extend(child.imports.get_mut().drain().map(|(_, child)| child));
            }
        }
    }
}

#[cfg(test)]
pub(crate) fn style_sheet_import(sheet: &NativeStyleSheet, rule_identity: u64) -> *const NativeStyleSheet {
    sheet
        .imports
        .borrow()
        .get(&rule_identity)
        .map_or(std::ptr::null(), |imported| Rc::into_raw(imported.clone()))
}

pub(crate) fn style_sheet_matches_dark_color_scheme(
    sheet: &NativeStyleSheet,
    environment: MediaEnvironment<'_>,
) -> bool {
    fn visit(sheet: &NativeStyleSheet, rule: RuleRef<'_>, environment: MediaEnvironment<'_>) -> ControlFlow<()> {
        if !rule.cached_condition_holds() {
            return ControlFlow::Continue(());
        }
        match rule.rule_type() {
            NativeRuleType::Media if rule.matches_dark_color_scheme(environment) => ControlFlow::Break(()),
            NativeRuleType::Import => {
                if let Some(imported) = sheet.imported_sheet(rule.identity()) {
                    visit_sheet(&imported, environment)?;
                }
                ControlFlow::Continue(())
            }
            _ => rule.visit_children(&mut |child| visit(sheet, child, environment)),
        }
    }

    fn visit_sheet(sheet: &NativeStyleSheet, environment: MediaEnvironment<'_>) -> ControlFlow<()> {
        if !sheet.media.matches() || sheet.flag(NativeStyleSheetFlag::Disabled) {
            return ControlFlow::Continue(());
        }
        if sheet.media.matches_dark_color_scheme(environment) {
            return ControlFlow::Break(());
        }
        let rules = sheet.rule_sheet();
        rules
            .rules
            .visit_media_holding_rules(&mut |rule| visit(&rules, rule, environment))
    }

    visit_sheet(sheet, environment).is_break()
}

/// Queue inherited condition gates for the document engine, and, where `gates_non_author_sheet`, whether the conditions of
/// the sheet, a user-agent or user sheet, hold.
pub(crate) fn publish_conditions(
    sheet: &NativeStyleSheet,
    host: &crate::render_state::DocumentHost,
    environment: MediaEnvironment<'_>,
    gates_non_author_sheet: bool,
) {
    let mut conditions = Vec::new();
    sheet.visit_conditions(environment, true, &mut |identity, holds| {
        conditions.push((identity, holds));
    });
    write_rule_conditions(host, conditions);
    if gates_non_author_sheet {
        let conditions_hold = sheet.flags.get() & NativeStyleSheetFlag::Disabled as u8 == 0 && sheet.media.matches();
        crate::css::style::non_author_sheets::set_conditions_hold(host, sheet.identity, conditions_hold);
    }
}

/// Adds a sheet to the document's style engine standing for `sheet`, a user agent sheet the process published, attaches
/// it to the document before the sheet number `successor`, and answers the number the host gave it. The rules whose
/// conditions do not hold in the document are queued as such: those of the others hold until it hears otherwise.
pub(crate) fn user_agent_style_sheet_attach(
    sheet: &NativeStyleSheet,
    host: &crate::render_state::DocumentHost,
    successor: u32,
    environment: MediaEnvironment<'_>,
) -> u32 {
    let sheet_id = crate::css::style::rule_writes::add_user_agent_sheet(host, sheet.identity);
    crate::css::style::sheet_input::attach_sheet(
        host,
        sheet_id,
        crate::css::style::tree::TreeScopeID::DOCUMENT,
        successor,
    );
    let mut conditions = Vec::new();
    sheet.visit_conditions(environment, true, &mut |identity, holds| {
        if !holds {
            conditions.push((identity, holds));
        }
    });
    write_rule_conditions(host, conditions);
    sheet_id
}

/// The thread that builds a user agent index ahead of the documents that need it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum UserAgentIndexThread {
    /// One of its own, so that the calling thread goes on meanwhile.
    OfItsOwn,
    /// The calling one, which a process uses that must not start a thread yet.
    Calling,
}

/// Have the process keep the rules of the default user agent sheet, where it does not yet, and build the user agent
/// index of the documents deciding with that sheet alone, as `environment` says its conditions, ahead of the document
/// that would otherwise build it as it first needs it.
pub(crate) fn prepare_user_agent_style_sheet(environment: MediaEnvironment<'_>, index_on: UserAgentIndexThread) {
    let sheet = &*user_agent_sheet(UserAgentStyleSheetKind::Default);
    crate::css::rule::compilation::user_agent_style_sheet_publish(sheet, environment);
    let mut failing = Vec::new();
    sheet.visit_conditions(environment, true, &mut |identity, holds| {
        if !holds {
            failing.push(identity);
        }
    });
    crate::render_state::process_style().index_user_agent_sheet_ahead(sheet.identity(), &failing, index_on);
}

/// The same, on this thread, for the documents of a page that runs scripts and that nothing else is known of yet: the
/// conditions of the sheet ask no more than that.
#[unsafe(no_mangle)]
pub extern "C" fn rust_css_prepare_user_agent_rules_before_any_document() {
    let features = MediaFeatureEnvironment {
        inner_width: 800,
        inner_height: 600,
        viewport: FfiViewportSize {
            width: 800.0,
            height: 600.0,
        },
        screen_width: 800,
        screen_height: 600,
        web_exposed_screen_width: 800.0,
        web_exposed_screen_height: 600.0,
        device_pixel_ratio: 1.0,
        scripting_is_enabled: true,
        ..Default::default()
    };
    prepare_user_agent_style_sheet(MediaEnvironment::new(Some(&features)), UserAgentIndexThread::Calling);
}

/// Lets go of the parsed sheets and sheet segments only the process keeps and nothing asked for lately.
#[unsafe(no_mangle)]
pub extern "C" fn rust_style_prune_kept_data() {
    crate::render_state::process_style().prune_kept_past_release();
}

/// Lets go of all the parsed sheets and sheet segments only the process keeps, for a process short of memory.
#[unsafe(no_mangle)]
pub extern "C" fn rust_style_release_kept_data() {
    crate::render_state::process_style().release_kept_past_release();
}

/// Lets go of the shaped texts that the process keeps, for a process short of memory.
#[unsafe(no_mangle)]
pub extern "C" fn rust_style_release_shaped_texts() {
    libgfx_rust::text_layout::clear_shaping_cache();
    crate::render_state::release_unused_memory_of_style_layout_threads();
}

/// Writes whether the conditions of each rule hold, for the rules the engine has.
pub(crate) fn write_rule_conditions(host: &crate::render_state::DocumentHost, conditions: Vec<(u64, bool)>) {
    if conditions.is_empty() {
        return;
    }
    host.write_rules(crate::css::style::rule_writes::RuleWrite::RuleConditions(
        conditions.into(),
    ));
}

// Keep first-seen sibling order and emit descendants before their parent, including the
// implicit outer layer. Names remain UTF-16 and each distinct qualified name is copied once.
pub(super) fn cascade_layer_order<S: std::ops::Deref<Target = NativeStyleSheet>>(
    sheets: impl IntoIterator<Item = S>,
) -> Vec<Vec<u16>> {
    let mut names = HashMap::<Vec<u16>, usize>::new();
    let mut children = vec![Vec::<usize>::new()];
    let mut prefix = Vec::new();
    let mut traversal_prefix = Vec::new();
    for sheet in sheets {
        sheet.visit_layer_names(&mut traversal_prefix, &mut |name| {
            prefix.clear();
            let mut parent = 0;
            // NB: An escaped period belongs to the identifier, so it does not introduce a nested layer.
            let mut escaped = false;
            for part in name.split(|&unit| {
                let is_separator = !escaped && unit == u16::from(b'.');
                escaped = !escaped && unit == u16::from(b'\\');
                is_separator
            }) {
                if !prefix.is_empty() {
                    prefix.push(u16::from(b'.'));
                }
                prefix.extend_from_slice(part);
                parent = if let Some(&index) = names.get(prefix.as_slice()) {
                    index
                } else {
                    let index = children.len();
                    names.insert(prefix.clone(), index);
                    children[parent].push(index);
                    children.push(Vec::new());
                    index
                };
            }
        });
    }
    let mut qualified = vec![Vec::new(); children.len()];
    for (name, index) in names {
        qualified[index] = name;
    }
    fn flatten(index: usize, children: &[Vec<usize>], names: &mut [Vec<u16>], result: &mut Vec<Vec<u16>>) {
        for &child in &children[index] {
            flatten(child, children, names, result);
        }
        result.push(std::mem::take(&mut names[index]));
    }
    let mut result = Vec::with_capacity(children.len());
    flatten(0, &children, &mut qualified, &mut result);
    result
}

/// Visits the effective rules of type `rule_type` of `sheets` in document order, each with the rank of its normal cascade
/// layer precedence, or none for a rule outside any layer.
pub(crate) fn visit_rules_with_layer_ranks<S: std::ops::Deref<Target = NativeStyleSheet>>(
    sheets: &[S],
    rule_type: NativeRuleType,
    visit: &mut impl FnMut(RuleRef<'_>, &[Arc<ContainerConditionsData>], Option<usize>),
) {
    let mut ranks = None;
    for sheet in sheets {
        sheet.visit_effective_rule_data(FfiRuleTraversalOrder::Preorder, &[], &mut |rule, prefix, containers| {
            if rule.rule_type() != rule_type {
                return;
            }
            let rank = if prefix.is_empty() {
                None
            } else {
                let ranks = ranks.get_or_insert_with(|| {
                    cascade_layer_order(sheets.iter().map(|sheet| &**sheet))
                        .into_iter()
                        .enumerate()
                        .map(|(rank, name)| (name, rank))
                        .collect::<HashMap<_, _>>()
                });
                let Some(&rank) = ranks.get(prefix) else {
                    return;
                };
                Some(rank)
            };
            visit(rule, containers, rank);
        });
    }
}

/// The identities of the font-face rules of `sheets` in document order, each with the rank of its normal cascade layer
/// precedence, or none for a rule outside any layer.
pub(crate) fn font_face_rules_with_layer_ranks(sheets: &[Rc<NativeStyleSheet>]) -> Vec<(u64, Option<usize>)> {
    let mut rules = Vec::new();
    visit_rules_with_layer_ranks(sheets, NativeRuleType::FontFace, &mut |rule, _, rank| {
        rules.push((rule.identity(), rank));
    });
    rules
}

/// The name the engine knows the layer `name` of a user style sheet by. Each origin has layers of its own, so it is none
/// an author style sheet can give a layer: no CSS identifier holds a null.
pub(crate) fn user_layer_name(name: &[u16]) -> Vec<u16> {
    std::iter::once(0).chain(name.iter().copied()).collect()
}

/// Publishes the layer order of `sheets`, the ordered, active author sheets of `tree_scope`, and of `user_sheets`, the
/// user sheets that rank their layers there, and answers whether they name layers. `prepare` flushes what the host
/// defers, without the engine borrowed.
pub(crate) fn publish_layer_order(
    sheets: &[Rc<NativeStyleSheet>],
    user_sheets: &[Rc<NativeStyleSheet>],
    host: &crate::render_state::DocumentHost,
    tree_scope: u32,
    previously_had_layers: bool,
    prepare: impl FnOnce(),
) -> bool {
    // NB: Only layers of one origin are ever compared, so where those of another rank among them does not matter.
    let mut names: Vec<_> = cascade_layer_order(user_sheets.iter().map(|sheet| sheet.rule_sheet()))
        .into_iter()
        .filter(|name| !name.is_empty())
        .map(|name| user_layer_name(&name))
        .collect();
    names.extend(cascade_layer_order(sheets.iter().map(|sheet| sheet.rule_sheet())));
    let has_layers = names.len() > 1;
    // Unlayered attachment needs no topology transaction, but removing the last named layer
    // must clear the engine's old ranks.
    if has_layers || previously_had_layers {
        prepare();
        host.write_rules(crate::css::style::rule_writes::RuleWrite::LayerOrder { tree_scope, names });
        // NB: A @position-try name with rules in several layers resolves by the layer order, which a media query can
        //     move without any rule moving.
        crate::layout::layout_changes::queue(
            host,
            crate::layout::layout_changes::LayoutChange::RelayoutBoxesLaidOutByScrolledAnchors,
        );
    }
    has_layers
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::declaration_block::SharedDeclarationBlock;
    use crate::css::parser::syntax_parser::{ParsedStyleSheet, parse_shared_stylesheet};
    use crate::css::parser::value_parser::ParseContext;

    fn parse(source: &str) -> std::sync::Arc<ParsedStyleSheet> {
        let units: Vec<_> = source.encode_utf16().collect();
        // All fields are booleans, integers, or nullable pointers; zero is an empty parser context.
        let context = ParseContext::default();
        parse_shared_stylesheet(crate::css::css_tokenizer::TokenizerInput::Utf16(&units), Some(&context))
    }

    fn sheet(parsed: &std::sync::Arc<ParsedStyleSheet>) -> Rc<NativeStyleSheet> {
        NativeStyleSheet::new(
            NativeRuleList::from_parsed(parsed.clone()),
            MediaList::new(Default::default()),
        )
    }

    fn set_media(sheet: &NativeStyleSheet, text: &str) {
        let units: Vec<_> = text.encode_utf16().collect();
        sheet
            .media
            .set_text(crate::css::css_tokenizer::TokenizerInput::Utf16(&units));
    }

    #[test]
    fn native_publication_keeps_style_data_immutable() {
        use crate::css::style::StyleEngine;
        use crate::css::style::pipeline::rule_store::{CascadeOrigin, RuleKind};
        let rules = NativeRuleList::from_parsed(parse(".文字 { width: 13px; transition: width 1s; }"));
        let rule = &rules.rule_at(0);
        let style = rule.style_rule();
        assert!(style.declarations.is_immutable());
        let declarations = rule.cascade_declarations().unwrap();
        assert!(SharedDeclarationBlock::ptr_eq(
            &declarations,
            &style.declarations.data()
        ));
        assert!(
            declarations
                .properties()
                .entries()
                .iter()
                .any(|entry| { crate::css::property_metadata::property_defines_a_css_transition(entry.property()) })
        );
        let mut engine = StyleEngine::new();
        let sheet = engine.add_sheet(CascadeOrigin::Author);
        let id = engine.add_non_matching_rule(sheet, None, RuleKind::Style);
        engine.publish_block_declarations(id, &declarations);
        assert!(style.declarations.is_immutable());
    }

    #[test]
    fn cascade_targets_retain_immutable_snapshots_without_promoting_style_owners() {
        use crate::css::property_metadata::property_id;
        use crate::css::style::StyleEngine;
        use crate::css::style::pipeline::rule_store::{CascadeOrigin, RuleKind};
        use crate::css::style::rule_writes::publish_native_rule_declarations;

        let rules = NativeRuleList::from_parsed(parse(".文字 { width: 13px; --幅: 19px; }"));
        let media = MediaList::new(Default::default());
        let source = NativeStyleSheet::new(rules.clone(), media);
        let source_lifetime = Rc::downgrade(&source);
        let source_identity = source.identity();
        let rule = rules.rule_at(0);
        let retained_rule = Rc::clone(&rule);
        let rule_lifetime = Rc::downgrade(&retained_rule);
        drop(retained_rule);
        let style = rule.style_rule();
        let mut engine = StyleEngine::new();
        let sheet = engine.add_sheet(CascadeOrigin::Author);
        let id = engine.add_non_matching_rule(sheet, None, RuleKind::Style);
        engine.register_native_rule(
            id,
            rule.cssom_identity(),
            source.identity(),
            std::sync::Arc::default(),
            Box::default(),
            false,
        );
        // NB: The engine reads the declarations through the rule, which holds the block published to it.
        publish_native_rule_declarations(&mut engine, rule.cascade_declarations(), id);
        let source_of = |engine: &StyleEngine| engine.rule_source(id);
        let target = source_of(&engine).unwrap();
        let snapshot = target.declarations;
        assert_eq!(target.sheet_identity, source_identity);
        assert!(style.declarations.is_immutable());
        assert!(SharedDeclarationBlock::ptr_eq(&snapshot, &style.declarations.data()));
        let identity = target.identity;

        let declarations = style.declarations.clone();
        assert!(declarations.remove(property_id::WIDTH));
        let owner = rule
            .declaration_owner_identity()
            .and_then(|identity| engine.native_rule_id(identity))
            .expect("the rule owns its declarations");
        publish_native_rule_declarations(&mut engine, rule.cascade_declarations(), owner);
        let target = source_of(&engine).unwrap();
        let edited_snapshot = target.declarations;
        assert_eq!(target.identity, identity);
        assert!(!SharedDeclarationBlock::ptr_eq(&snapshot, &edited_snapshot));
        drop(declarations);
        drop(rule);
        rules.clear();
        drop(source);
        drop(rules);
        assert!(source_lifetime.upgrade().is_none());
        assert!(rule_lifetime.upgrade().is_none());
        // The program reads its published snapshot, not a live document-local rule record.
        let target = source_of(&engine).unwrap();
        assert!(SharedDeclarationBlock::ptr_eq(&edited_snapshot, &target.declarations));
        assert_eq!(target.identity, identity);
        assert_eq!(target.sheet_identity, source_identity);
        engine.remove_style_rule(id);
        assert!(source_of(&engine).is_none());
        drop(engine);
        assert!(
            snapshot
                .properties()
                .iter()
                .any(|property| property.property_id == property_id::WIDTH)
        );
        assert!(edited_snapshot.properties().is_empty());
        assert_eq!(
            snapshot.custom_properties().get(0).unwrap().name.units(),
            "--幅".encode_utf16().collect::<Vec<_>>()
        );
        assert_eq!(
            edited_snapshot.custom_properties().get(0).unwrap().name.units(),
            snapshot.custom_properties().get(0).unwrap().name.units()
        );
    }

    #[test]
    fn unconditional_sheet_records_a_media_baseline_per_document() {
        let first = Rc::new(());
        let second = Rc::new(());
        let plain = sheet(&parse(".target { color: red }"));
        assert!(plain.match_without_media_queries(&first));
        assert!(plain.media_state() == NativeStyleSheetMediaState::Matched);
        assert!(plain.match_without_media_queries(&first));

        let evaluate = || {
            plain.with_document_media_state(&first, |state| {
                plain.evaluate_media_queries(MediaEnvironment::new(None), state, &mut |_, _| {})
            })
        };
        set_media(&plain, "not all");
        assert!(!plain.match_without_media_queries(&first));
        assert!(evaluate().sheet_changed);
        set_media(&plain, "");
        assert!(plain.match_without_media_queries(&second));
        assert!(!plain.match_without_media_queries(&first));
        assert!(evaluate().sheet_changed);
        assert!(plain.match_without_media_queries(&first));

        for source in [
            "@import 'sheet.css';",
            "@layer a { @media all { .target { color: red } } }",
        ] {
            assert!(!sheet(&parse(source)).match_without_media_queries(&first));
        }
    }

    #[test]
    fn an_inserted_media_rule_preserves_other_results_and_leaves_on_removal() {
        let sheet = sheet(&parse(&"@media all { .a {} }".repeat(4096)));
        let document = Rc::new(());
        let environment = MediaEnvironment::new(None);
        let rules = sheet.rules();
        let first = rules.rule_at(0);
        let last = rules.rule_at(4095);
        sheet.with_document_media_state(&document, |state| {
            sheet.evaluate_media_queries(environment, state, &mut |_, _| {});
            assert_eq!(state.rules.len(), 4096);
            state.rules.insert(first.identity, false);
            state.rules.remove(&last.identity);
            sheet.evaluate_inserted_media(environment, state, RuleRef::Materialized(&last));
            assert_eq!(state.rules.get(&first.identity), Some(&false));
            assert_eq!(state.rules.get(&last.identity), Some(&true));
        });
        rules.remove(4095);
        sheet.forget_rule_media(RuleRef::Materialized(&last), None);
        sheet.with_document_media_state(&document, |state| {
            assert_eq!(state.rules.len(), 4095);
            assert!(!state.rules.contains_key(&last.identity));
        });
    }

    #[test]
    fn an_import_leaves_the_media_baseline_with_its_descendants() {
        let root = sheet(&parse("@import 'child.css'; @media all {}"));
        let child = sheet(&parse("@media all {}"));
        let import = root.rules().rule_at(0);
        root.set_import(import.identity, Some(child.clone()));
        let document = Rc::new(());
        root.with_document_media_state(&document, |state| {
            root.evaluate_media_queries(MediaEnvironment::new(None), state, &mut |_, _| {});
            assert_eq!(state.imports.len(), 1);
            assert_eq!(state.rules.len(), 2);
        });
        root.set_import(import.identity, None);
        root.forget_rule_media(RuleRef::Materialized(&import), Some(&child));
        root.with_document_media_state(&document, |state| {
            assert!(state.imports.is_empty());
            assert_eq!(state.rules.len(), 1);
        });
    }

    #[test]
    fn media_cache_invalidation_reads_shared_rules_without_owners() {
        let environment = MediaEnvironment::new(None);
        for (text, reaches_cache) in [
            ("@media all { .target { color: red; } }", false),
            ("@media all { @keyframes motion { from { opacity: 0; } } }", true),
            ("@container (width > 1px) { .target { color: red; } }", true),
            ("@media all { @starting-style { .target { color: red; } } }", true),
        ] {
            let sheet = sheet(&parse(text));
            let owners = crate::css::rule::RULE_OWNER_ALLOCATIONS.get();
            let mut state = NativeMediaEvaluationState::default();
            let initial = sheet.evaluate_media_queries(environment, &mut state, &mut |_, _| {});
            assert!(!initial.any_changed);
            assert!(!initial.style_cache_inputs_changed);
            set_media(&sheet, "not all");
            let changed = sheet.evaluate_media_queries(environment, &mut state, &mut |_, _| {});
            assert!(changed.sheet_changed);
            assert_eq!(changed.style_cache_inputs_changed, reaches_cache);
            assert_eq!(crate::css::rule::RULE_OWNER_ALLOCATIONS.get(), owners);
        }
    }

    #[test]
    fn cascade_layers_merge_shared_sheets_and_imports_in_first_seen_order() {
        let parsed = parse("@import 'child.css' layer(輸入); @layer 外.後, 別; @layer 外 { @layer 前 {} }");
        let first = sheet(&parsed);
        let shared = sheet(&parsed);
        let child = sheet(&parse("@layer 子.葉, 子.先;"));
        let import = crate::css::rule::rule_list_identity_at(&first.rules, 0);
        first.imports.borrow_mut().insert(import, child);
        let other = sheet(&parse("@layer 別.中, 外.後, 最後;"));
        let owners = crate::css::rule::RULE_OWNER_ALLOCATIONS.get();
        let names = cascade_layer_order([first.as_ref(), shared.as_ref(), other.as_ref()]);
        assert_eq!(
            names,
            [
                "輸入.子.葉",
                "輸入.子.先",
                "輸入.子",
                "輸入",
                "外.後",
                "外.前",
                "外",
                "別.中",
                "別",
                "最後",
                ""
            ]
            .map(|name| name.encode_utf16().collect::<Vec<_>>())
        );
        assert_eq!(crate::css::rule::RULE_OWNER_ALLOCATIONS.get(), owners);
        assert_eq!(cascade_layer_order::<&NativeStyleSheet>([]), [Vec::<u16>::new()]);
        set_media(&first, "not all");
        assert_eq!(cascade_layer_order([first.as_ref()]), [Vec::<u16>::new()]);
    }

    #[test]
    fn shared_parse_has_independent_live_rules_media_and_flags() {
        let parsed = parse(".文字 { width: 13px; } .雪 { width: 17px; }");
        let first = sheet(&parsed);
        set_media(&first, "screen");
        let second = NativeStyleSheet::new(NativeRuleList::from_parsed(parsed.clone()), first.media.share());
        assert!(first.flag(NativeStyleSheetFlag::OriginClean));
        for flag in [
            NativeStyleSheetFlag::Disabled,
            NativeStyleSheetFlag::Alternate,
            NativeStyleSheetFlag::Constructed,
            NativeStyleSheetFlag::DisallowModification,
        ] {
            let mask = flag as u8;
            assert_eq!(first.flags.get() & mask, 0);
            first.set_flag(flag, true);
            assert_ne!(first.flags.get() & mask, 0);
            assert_eq!(second.flags.get() & mask, 0);
        }
        first.set_flag(NativeStyleSheetFlag::OriginClean, false);
        first.set_flag(NativeStyleSheetFlag::Disabled, false);
        assert!(first.flag(NativeStyleSheetFlag::Constructed));
        assert!(second.flag(NativeStyleSheetFlag::OriginClean));
        first.rules.remove(0);
        set_media(&first, "print, screen");
        assert_eq!(second.rules.len(), 2);
        assert_eq!(second.media.length(), 1);
        assert_eq!(sheet(&parsed).rules.len(), 2);
        drop(parsed);

        let retained = first.clone();
        drop(first);
        let rules = retained.rules.clone();
        let media = retained.media.clone();
        drop(retained);
        assert_eq!(rules.len(), 1);
        assert_eq!(media.length(), 2);
    }

    fn layer_names(sheet: &NativeStyleSheet) -> Vec<Vec<u16>> {
        let mut names = Vec::new();
        let mut prefix: Vec<_> = "根".encode_utf16().collect();
        sheet.visit_layer_names(&mut prefix, &mut |name| names.push(name.to_vec()));
        assert_eq!(prefix, "根".encode_utf16().collect::<Vec<_>>());
        names
    }

    fn assert_layers(sheet: &NativeStyleSheet, expected: &[&str]) {
        assert_eq!(
            layer_names(sheet),
            expected
                .iter()
                .map(|name| name.encode_utf16().collect::<Vec<_>>())
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn shared_sheet_notes_font_rules_including_nested_ones() {
        let parsed = parse(".item { font-family: Family }");
        assert!(!parsed.has_font_rules);
        assert!(parse("@media all { @font-face { font-family: Family; src: local(Test) } }").has_font_rules);
        assert!(parse("@font-feature-values Family { @styleset { nice: 1 } }").has_font_rules);
        assert!(parse("@font-palette-values --colors { font-family: Family }").has_font_rules);
    }

    #[test]
    fn counter_styles_follow_edits_to_an_imported_sheet() {
        let parent = sheet(&parse("@import 'other.css';"));
        let child = sheet(&parse(".item { list-style-type: custom }"));
        let import = crate::css::rule::rule_list_identity_at(parent.rules(), 0);
        parent.set_import(import, Some(child.clone()));
        let collects_counter_styles = || {
            let mut rules = crate::css::counter_style::CounterStyleRules::default();
            rules.add_rules_from_sheet(&parent, 0);
            !rules.is_empty()
        };
        assert!(!collects_counter_styles());
        let counter = sheet(&parse("@counter-style custom { system: cyclic; symbols: x; }"));
        child.rules.insert(0, counter.rules.rule_at(0));
        assert!(collects_counter_styles());
        child.rules.remove(0);
        assert!(!collects_counter_styles());
    }

    #[test]
    fn counter_style_rules_follow_edits_to_a_shared_sheet() {
        let parsed = parse(".item { list-style-type: custom }");
        let first = sheet(&parsed);
        let second = sheet(&parsed);
        let counter = sheet(&parse(
            "@media all { @counter-style custom { system: cyclic; symbols: x; } }",
        ));
        let has_counter_styles = crate::css::rule::read::rule_list_has_counter_style_rules;
        assert!(has_counter_styles(counter.rules()));
        first.rules.insert(0, counter.rules.rule_at(0));
        assert!(has_counter_styles(first.rules()));
        assert!(!has_counter_styles(second.rules()));
        first.rules.remove(0);
        assert!(!has_counter_styles(first.rules()));
    }

    #[test]
    fn layer_names_follow_edits_to_initially_unlayered_sheets() {
        let parsed = parse(".item { color: green }");
        assert!(!parsed.has_layer_or_import_rules);
        let first = sheet(&parsed);
        let second = sheet(&parsed);
        assert_layers(&first, &[]);
        let layer = sheet(&parse("@layer added;"));
        first.rules.insert(0, layer.rules.rule_at(0));
        assert_layers(&first, &["根.added"]);
        assert_layers(&second, &[]);
        first.rules.remove(0);
        assert_layers(&first, &[]);

        assert!(parse("@media all { @layer nested; }").has_layer_or_import_rules);
        assert!(parse("@import 'other.css';").has_layer_or_import_rules);
    }

    #[test]
    fn effective_rules_preserve_order_conditions_and_layer_context() {
        use crate::css::rule::NativeRuleType as Type;

        let sheet = sheet(&parse(
            "@import 'one.css' layer(入口); @layer 外 { @layer 内 { .子 {} } @media not all { .隠 {} } @supports (unknown: value) { .無 {} } @supports (display: block) { .有 {} } @container (width > 999px) { .幅 {} } @function --値() { @media all { result: 1; } } @keyframes 動 { from { opacity: 0; } } }",
        ));
        assert_eq!(sheet.rules.len(), 2);
        #[derive(Default)]
        struct Visited {
            types: Vec<u16>,
            layers: Vec<Vec<u16>>,
        }
        let visit = |order| {
            let owners = crate::css::rule::RULE_OWNER_ALLOCATIONS.get();
            let mut visited = Visited::default();
            let prefix: Vec<_> = "根".encode_utf16().collect();
            sheet.visit_effective_rule_data(order, &prefix, &mut |rule, prefix, _| {
                visited.types.push(rule.rule_type() as u16);
                visited.layers.push(prefix.to_vec());
                if rule.rule_type() == Type::Container {
                    assert!(rule.container().unwrap().contains_size_feature());
                }
            });
            assert_eq!(crate::css::rule::RULE_OWNER_ALLOCATIONS.get(), owners);
            visited
        };
        let check = |visited: Visited, types: &[Type], layers: &[&str]| {
            assert_eq!(visited.types, types.iter().map(|kind| *kind as u16).collect::<Vec<_>>());
            assert_eq!(
                visited.layers,
                layers
                    .iter()
                    .map(|layer| layer.encode_utf16().collect::<Vec<_>>())
                    .collect::<Vec<_>>()
            );
        };
        check(
            visit(FfiRuleTraversalOrder::Preorder),
            &[
                Type::Import,
                Type::LayerBlock,
                Type::LayerBlock,
                Type::Style,
                Type::Media,
                Type::Supports,
                Type::Supports,
                Type::Style,
                Type::Container,
                Type::Style,
                Type::Function,
                Type::Keyframes,
            ],
            &[
                "根",
                "根",
                "根.外",
                "根.外.内",
                "根.外",
                "根.外",
                "根.外",
                "根.外",
                "根.外",
                "根.外",
                "根.外",
                "根.外",
            ],
        );
        check(
            visit(FfiRuleTraversalOrder::Postorder),
            &[
                Type::Import,
                Type::Style,
                Type::LayerBlock,
                Type::Media,
                Type::Supports,
                Type::Style,
                Type::Supports,
                Type::Style,
                Type::Container,
                Type::Function,
                Type::Keyframes,
                Type::LayerBlock,
            ],
            &[
                "根",
                "根.外.内",
                "根.外",
                "根.外",
                "根.外",
                "根.外",
                "根.外",
                "根.外",
                "根.外",
                "根.外",
                "根.外",
                "根",
            ],
        );
    }

    #[test]
    fn effective_rules_follow_native_imports_in_both_orders() {
        let root = sheet(&parse("@import 'middle.css' layer(外); .最後 {}"));
        let middle = sheet(&parse("@import 'leaf.css' layer(中); .隣 {}"));
        let leaf = sheet(&parse(".雪 {}"));
        let identity = |sheet: &NativeStyleSheet, index: usize| {
            let mut identities = Vec::new();
            let _ = sheet.rules.visit_rules(&mut |rule| {
                identities.push(rule.identity());
                std::ops::ControlFlow::Continue(())
            });
            identities[index]
        };
        let root_import = identity(&root, 0);
        let middle_import = identity(&middle, 0);
        let leaf_rule = identity(&leaf, 0);
        let middle_rule = identity(&middle, 1);
        let root_rule = identity(&root, 1);
        root.set_import(root_import, Some(middle.clone()));
        middle.set_import(middle_import, Some(leaf.clone()));
        let owners = crate::css::rule::RULE_OWNER_ALLOCATIONS.get();
        let mut prefix = Vec::with_capacity(32);
        prefix.extend("根".encode_utf16());
        let storage = prefix.as_ptr();
        let mut layers = Vec::new();
        root.visit_layer_names(&mut prefix, &mut |name| {
            assert_eq!(name.as_ptr(), storage);
            layers.push(name.to_vec());
        });
        assert_eq!(
            layers,
            ["根.外.中", "根.外"].map(|name| name.encode_utf16().collect::<Vec<_>>())
        );
        assert_eq!(prefix, "根".encode_utf16().collect::<Vec<_>>());
        assert_eq!(crate::css::rule::RULE_OWNER_ALLOCATIONS.get(), owners);
        let collect = |order| {
            let owners = crate::css::rule::RULE_OWNER_ALLOCATIONS.get();
            let mut rules: Vec<(u64, Vec<u16>)> = Vec::new();
            let prefix: Vec<_> = "根".encode_utf16().collect();
            root.visit_effective_rule_data(order, &prefix, &mut |rule, prefix, _| {
                rules.push((rule.identity(), prefix.to_vec()));
            });
            assert_eq!(crate::css::rule::RULE_OWNER_ALLOCATIONS.get(), owners);
            rules
        };
        let entry = |identity, prefix: &str| (identity, prefix.encode_utf16().collect::<Vec<_>>());
        assert_eq!(
            collect(FfiRuleTraversalOrder::Preorder),
            vec![
                entry(root_import, "根"),
                entry(middle_import, "根.外"),
                entry(leaf_rule, "根.外.中"),
                entry(middle_rule, "根.外"),
                entry(root_rule, "根"),
            ]
        );
        assert_eq!(
            collect(FfiRuleTraversalOrder::Postorder),
            vec![
                entry(leaf_rule, "根.外.中"),
                entry(middle_import, "根.外"),
                entry(middle_rule, "根.外"),
                entry(root_import, "根"),
                entry(root_rule, "根"),
            ]
        );
        set_media(&middle, "not all");
        assert_eq!(
            collect(FfiRuleTraversalOrder::Preorder),
            vec![entry(root_import, "根"), entry(root_rule, "根")]
        );
        set_media(&middle, "");
        middle.set_import(middle_import, None);
        assert_eq!(
            collect(FfiRuleTraversalOrder::Preorder),
            vec![
                entry(root_import, "根"),
                entry(middle_import, "根.外"),
                entry(middle_rule, "根.外"),
                entry(root_rule, "根"),
            ]
        );
        set_media(&root, "not all");
        assert!(collect(FfiRuleTraversalOrder::Preorder).is_empty());
    }

    #[test]
    fn imports_after_layer_statements_are_active() {
        let root = sheet(&parse(
            "@layer a; @layer b; @import 'first.css'; @import 'second.css'; .c {}",
        ));
        let children = [sheet(&parse(".first {}")), sheet(&parse(".second {}"))];
        let imports = root.import_rules();
        assert_eq!(imports.iter().map(|import| import.0).collect::<Vec<_>>(), [2, 3]);
        for ((_, identity), child) in imports.iter().zip(&children) {
            root.set_import(*identity, Some(child.clone()));
        }
        let mut visited = Vec::new();
        root.for_each_loaded_import(|imported| visited.push(imported.identity()));
        assert_eq!(visited, children.map(|child| child.identity()));
    }

    #[test]
    fn imports_retain_children_until_replaced_or_detached() {
        let root = sheet(&parse("@import 'middle.css' layer(外); @layer 末;"));
        let middle = sheet(&parse("@import 'leaf.css' layer(中); @layer 隣;"));
        let leaf = sheet(&parse("@layer 内;"));
        let root_import = &root.rules.rule_at(0);
        let middle_import = &middle.rules.rule_at(0);
        let root_id = root_import.cssom_identity();
        let middle_id = middle_import.cssom_identity();
        middle.set_import(middle_id, Some(leaf.clone()));
        root.set_import(root_id, Some(middle.clone()));
        let weak_middle = Rc::downgrade(&middle);
        let weak_leaf = Rc::downgrade(&leaf);
        drop(middle);
        drop(leaf);
        assert_layers(&root, &["根.外.中.内", "根.外.中", "根.外.隣", "根.外", "根.末"]);
        let middle = weak_middle.upgrade().unwrap();
        let leaf = weak_leaf.upgrade().unwrap();
        let replacement = sheet(&parse("@layer 替;"));
        root.set_import(root_id, Some(replacement.clone()));
        drop(replacement);
        assert_layers(&root, &["根.外.替", "根.外", "根.末"]);
        root.set_import(root_id, None);
        assert!(style_sheet_import(&root, root_id).is_null());
        assert_layers(&root, &["根.外", "根.末"]);
        assert_layers(&middle, &["根.中.内", "根.中", "根.隣"]);
        set_media(&leaf, "not all");
        assert_layers(&middle, &["根.中", "根.隣"]);
        drop(middle);
        assert!(weak_middle.upgrade().is_none());
        let rules = leaf.rules.clone();
        drop(leaf);
        assert!(weak_leaf.upgrade().is_none());
        assert_eq!(rules.len(), 1);
    }

    #[test]
    fn deep_import_chains_release_iteratively() {
        let parsed = parse("@import 'child.css';");
        let mut child = sheet(&parsed);
        let leaf = Rc::downgrade(&child);
        for _ in 0..20_000 {
            let parent = sheet(&parsed);
            let rule = &parent.rules.rule_at(0);
            parent.imports.borrow_mut().insert(rule.cssom_identity(), child);
            child = parent;
        }
        drop(parsed);
        drop(child);
        assert!(leaf.upgrade().is_none());
    }
}
