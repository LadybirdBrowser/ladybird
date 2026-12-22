/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the fonts of a document take from the rules of a style sheet, and how its font faces reach the document. The
//! font faces themselves are objects of the bindings crate.

use super::font_face_descriptors::{FONT_FACE_AT_RULE, FontFaceDescriptor, FontFaceValues, with_viewport_as_container};
use super::font_face_sources::{LoadableFontSource, loadable_font_sources};
use super::scope_sheets::{FfiScopeSheets, for_each_sheet, with_document_length_resolution_context};
use crate::css::descriptor_block::DescriptorBlockData;
use crate::css::descriptor_metadata::descriptor_metadata;
use crate::css::font_palette_values::font_palette_values_families;
use crate::css::rule::read::RuleRef;
use crate::css::rule::{FfiRuleTraversalOrder, NativeRule, NativeRuleList, NativeRuleType, RulePayload};
use crate::css::static_data::StaticArc;
use crate::css::style_compute::FfiLengthResolutionContext;
use crate::css::style_sheet::{NativeStyleSheet, NativeStyleSheetFlag};
use crate::css::style_value::RetainedStyleValueData;
use crate::dom::node::NodeCell;
use crate::stage::OnMainThread;
use ak::Utf16FlyString;
use std::collections::HashSet;
use std::ops::ControlFlow;
use std::rc::Rc;

/// Names an @font-face rule of a style sheet. Sheets that share their parse share the identities of their rules.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct FontFaceRuleId {
    sheet: u64,
    pub rule: u64,
}

/// The descriptors of an @font-face rule.
pub struct FontFaceRuleDescriptors(StaticArc<DescriptorBlockData>);

impl FontFaceRuleDescriptors {
    pub fn of(rule: &NativeRule) -> Self {
        Self(
            RuleRef::Materialized(rule)
                .descriptors()
                .expect("an @font-face rule has descriptors"),
        )
    }

    /// Whether the rule must be considered when performing the font matching algorithm.
    ///
    /// @font-face rules require a font-family and src descriptor; if either of these are missing, the @font-face rule
    /// must not be considered when performing the font matching algorithm.
    /// https://drafts.csswg.org/css-fonts-4/#font-face-rule
    pub fn are_valid(&self) -> bool {
        self.0.value(FONT_FACE_AT_RULE, "font-family").is_some() && self.0.value(FONT_FACE_AT_RULE, "src").is_some()
    }

    /// The sources of the src descriptor a font can load from.
    pub fn sources(&self) -> Rc<[LoadableFontSource]> {
        self.0.value(FONT_FACE_AT_RULE, "src").map_or_else(
            || Rc::from(Vec::new()),
            |src| loadable_font_sources(&RetainedStyleValueData::from_arc(src.clone())),
        )
    }

    pub fn apply_to(&self, values: &mut FontFaceValues, length: &FfiLengthResolutionContext) {
        values.apply_rule_descriptors(&self.0, length);
    }
}

/// A rule that the fonts of a document take something from.
pub enum FontRule {
    FontFace {
        id: FontFaceRuleId,
        descriptors: FontFaceRuleDescriptors,
    },
    /// An @font-feature-values or @font-palette-values rule, which declares values for the families.
    FontValues(Vec<Utf16FlyString>),
}

fn families_with_font_values_declared_by(rule: RuleRef<'_>) -> Vec<Utf16FlyString> {
    let fly = |families: &[crate::css::css_string::CssString]| {
        families
            .iter()
            .map(|family| Utf16FlyString::from_utf16(family.units()))
            .collect()
    };
    match rule.font_feature_values() {
        Some(values) => fly(&values.families),
        None => fly(&font_palette_values_families(
            &rule.descriptors().expect("a @font-palette-values rule has descriptors"),
        )),
    }
}

/// The font rules among the rules of `sheet`, at any depth.
pub fn font_rules(sheet: &NativeStyleSheet) -> Vec<FontRule> {
    font_rules_in(sheet, sheet.shared_rules())
}

/// `rule`, a rule of `sheet`, and the rules inside it at any depth, as far as they are font rules.
pub fn font_rules_of_rule(sheet: &NativeStyleSheet, rule: &NativeRule) -> Vec<FontRule> {
    let mut font_rules = Vec::from_iter(font_rule_of(sheet, RuleRef::Materialized(rule)));
    if let Some(rules) = rule.child_rules() {
        font_rules.append(&mut font_rules_in(sheet, rules));
    }
    font_rules
}

fn font_rules_in(sheet: &NativeStyleSheet, rules: &NativeRuleList) -> Vec<FontRule> {
    let mut font_rules = Vec::new();
    // A constructed sheet can be adopted by many shadow roots. Until CSSOM exposes
    // or edits a rule, the parse tells us whether there can be any fonts to visit.
    if rules.shared_contents().is_some_and(|contents| !contents.has_font_rules) {
        return font_rules;
    }
    let _ = rules.visit_descendant_rules(&mut |rule| {
        font_rules.extend(font_rule_of(sheet, rule));
        ControlFlow::Continue(())
    });
    font_rules
}

fn font_rule_of(sheet: &NativeStyleSheet, rule: RuleRef<'_>) -> Option<FontRule> {
    match rule.rule_type() {
        NativeRuleType::FontFace => Some(FontRule::FontFace {
            id: sheet.font_face_rule_id(rule.identity()),
            descriptors: FontFaceRuleDescriptors(rule.descriptors().expect("an @font-face rule has descriptors")),
        }),
        NativeRuleType::FontFeatureValues | NativeRuleType::FontPaletteValues => {
            Some(FontRule::FontValues(families_with_font_values_declared_by(rule)))
        }
        _ => None,
    }
}

/// The families that the @font-feature-values rule, as it now is, declares values for.
pub fn families_with_font_values(rule: &NativeRule) -> Vec<Utf16FlyString> {
    families_with_font_values_declared_by(RuleRef::Materialized(rule))
}

/// Which @font-face rules of `sheet` apply. Imported sheets synchronize separately.
pub fn effective_font_face_rules(sheet: &NativeStyleSheet) -> HashSet<u64> {
    let mut effective = HashSet::new();
    let mut ancestor = Some(sheet.retained());
    while let Some(sheet) = ancestor {
        if sheet.flag(NativeStyleSheetFlag::Disabled) || !sheet.media().matches() {
            return effective;
        }
        ancestor = sheet.parent();
    }
    sheet.visit_effective_rule_data(FfiRuleTraversalOrder::Preorder, &[], &mut |rule, _, _| {
        if rule.rule_type() == NativeRuleType::FontFace {
            effective.insert(rule.identity());
        }
    });
    effective
}

/// The @font-face rules of the document's sheets in document order, each with the rank of its normal cascade layer
/// precedence, or none for a rule outside any layer.
pub fn font_face_rules_of_document(cx: impl OnMainThread, document: &NodeCell) -> Vec<(u64, Option<usize>)> {
    let mut sheets = Vec::new();
    for_each_sheet(
        crate::dom::bindings::node(cx, document),
        FfiScopeSheets::Active,
        &mut |sheet| {
            if sheet.media_matches() {
                sheets.push(sheet.retained());
            }
        },
    );
    crate::css::style_sheet::font_face_rules_with_layer_ranks(&sheets)
}

/// Lends the context that the lengths of a font face of `document` resolve against.
pub fn length_resolution_context_of_document(cx: impl OnMainThread, document: &NodeCell) -> FfiLengthResolutionContext {
    let mut context = FfiLengthResolutionContext::default();
    with_document_length_resolution_context(crate::dom::bindings::node(cx, document), &mut |length| {
        context = *length.expect("the document lends a length resolution context");
    });
    // NB: The flag is the lender's, which does not outlive the call.
    context.resolved_viewport_relative_length = std::ptr::null_mut();
    with_viewport_as_container(context)
}

impl NativeStyleSheet {
    pub fn font_face_rule_id(&self, rule: u64) -> FontFaceRuleId {
        FontFaceRuleId {
            sheet: self.identity(),
            rule,
        }
    }

    /// The base URL that the resources of the sheet resolve against, or an empty one where it has none of its own.
    pub fn style_resource_base_url(&self, _: impl OnMainThread) -> String {
        let mut base_url = String::new();
        super::sheet_input::with_base_url(self, None, &mut |url| {
            base_url = String::from_utf8_lossy(url).into_owned();
        });
        base_url
    }

    pub fn is_owned_by_a_document(&self, _: impl OnMainThread) -> bool {
        self.has_document_owner()
    }

    /// # Safety
    ///
    /// The caller roots or wraps the document before it next calls into C++.
    pub unsafe fn owning_document_cell(&self, _: impl OnMainThread) -> Option<&NodeCell> {
        // SAFETY: Guaranteed by the caller.
        self.owning_document()
            .map(|document| unsafe { &*std::ptr::from_ref(document.cell()) })
    }

    /// Whether the sheet, or one it is imported into, was injected into its document from outside of it.
    pub fn is_from_injected_sheet(&self) -> bool {
        let mut ancestor = Some(self.retained());
        while let Some(sheet) = ancestor {
            if sheet.flag(NativeStyleSheetFlag::Injected) {
                return true;
            }
            ancestor = sheet.parent();
        }
        false
    }

    /// The rule of the sheet with an identity, at any depth, which a change of it can go through.
    pub fn materialized_rule(&self, identity: u64) -> Option<Rc<NativeRule>> {
        let mut path = Vec::new();
        self.shared_rules().find_path(identity, &mut path);
        let (&last, parents) = path.split_last()?;
        let mut list = self.shared_rules().clone();
        for &index in parents {
            let rule = list.cssom_rule_at(index);
            list = rule.child_rules()?.clone();
        }
        Some(list.cssom_rule_at(last))
    }
}

/// Sets a descriptor of the @font-face rule `rule` of `sheet` to a value, as a change of the attribute of its connected
/// FontFace does.
pub fn set_font_face_rule_descriptor(
    cx: impl OnMainThread,
    sheet: &NativeStyleSheet,
    rule: &NativeRule,
    descriptor: FontFaceDescriptor,
    value: &RetainedStyleValueData,
) {
    super::sheet_input::flush_deferred_style_change_events(cx, sheet);
    let RulePayload::FontFace(block) = &rule.payload else {
        unreachable!("the rule is an @font-face rule");
    };
    let name: Vec<u16> = descriptor.name().encode_utf16().collect();
    let id = descriptor_metadata(FONT_FACE_AT_RULE, &name)
        .expect("a FontFace attribute reflects a descriptor")
        .id;
    block.set_value(id, &name, value.clone().into_arc());
}
