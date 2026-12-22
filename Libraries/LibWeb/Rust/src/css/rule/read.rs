/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{NativeRule, NativeRuleList, NativeRuleType, RulePayload};
use crate::css::container_conditions::ContainerConditionsData;
use crate::css::css_string::CssString;
use crate::css::declaration_block::SharedDeclarationBlock;
use crate::css::descriptor_block::{DescriptorBlockData, FfiDescriptorBlock};
use crate::css::ffi_support::FfiUtf16View;
use crate::css::font_feature_values::FontFeatureValuesData;
use crate::css::font_palette_values::font_palette_values_families;
use crate::css::function_signature::FunctionSignature;
use crate::css::import_rule::ImportRuleData;
use crate::css::layer_names::LayerNames;
use crate::css::media_list::MediaList;
use crate::css::namespace_rule::NamespaceRuleData;
use crate::css::parser::query_parser::MediaEnvironment;
use crate::css::parser::syntax_parser::SharedRule;
use crate::css::property_rule::PropertyRuleData;
use crate::css::scope_selectors::ScopeSelectors;
use crate::css::selector_parser::RustParsedSelectorList;
use crate::css::static_data::StaticArc;
use std::borrow::Cow;
use std::ops::ControlFlow;
use std::sync::Arc;

#[derive(Clone, Copy)]
pub(crate) enum RuleRef<'a> {
    Materialized(&'a NativeRule),
    Shared(SharedRule<'a>, &'a NativeRuleList),
}

// Borrowed for one host callback. Retaining immutable payload data never retains this view
// or creates a live CSSOM rule. The host must not keep the view past the callback.
pub struct NativeRuleView<'a> {
    pub(crate) rule: RuleRef<'a>,
    pub(crate) containers: &'a [Arc<ContainerConditionsData>],
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_rule_view_identity(view: &NativeRuleView<'_>) -> u64 {
    view.rule.identity()
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_rule_view_type(view: &NativeRuleView<'_>) -> NativeRuleType {
    view.rule.rule_type()
}

pub(crate) fn rule_list_has_implicit_scope(list: &NativeRuleList) -> bool {
    list.visit_descendant_rules(&mut |rule| {
        if rule.scope().is_some_and(|scope| scope.start.is_none()) {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    })
    .is_break()
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_rule_list_has_counter_style_rules(list: &NativeRuleList) -> bool {
    if list
        .shared_contents()
        .is_some_and(|sheet| !sheet.has_counter_style_rules)
    {
        return false;
    }
    list.visit_descendant_rules(&mut |rule| {
        if rule.rule_type() == NativeRuleType::CounterStyle {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    })
    .is_break()
}

pub(crate) fn rule_list_has_anonymous_layer(list: &NativeRuleList) -> bool {
    list.visit_descendant_rules(&mut |rule| {
        let anonymous = match rule {
            RuleRef::Materialized(rule) => match &rule.payload {
                RulePayload::LayerNames(names) if rule.rule_type == NativeRuleType::LayerBlock => {
                    names.names[0].units().is_empty()
                }
                _ => false,
            },
            RuleRef::Shared(rule, _) => rule.layer_name().is_some_and(<[u16]>::is_empty),
        };
        if anonymous {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    })
    .is_break()
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_rule_view_property(view: &NativeRuleView<'_>) -> *const PropertyRuleData {
    match view.rule {
        RuleRef::Materialized(rule) => match &rule.payload {
            RulePayload::Property(property) => Arc::as_ptr(property),
            _ => std::ptr::null(),
        },
        RuleRef::Shared(rule, _) => rule.property().map_or(std::ptr::null(), std::ptr::from_ref),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_rule_view_descriptors(view: &NativeRuleView<'_>) -> *mut FfiDescriptorBlock {
    Box::into_raw(Box::new(FfiDescriptorBlock::new(view.rule.descriptors().unwrap())))
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_rule_view_import(view: &NativeRuleView<'_>) -> *const ImportRuleData {
    match view.rule {
        RuleRef::Shared(rule, _) => Arc::as_ptr(rule.import().unwrap()),
        RuleRef::Materialized(rule) => {
            let RulePayload::Import { data, .. } = &rule.payload else {
                unreachable!()
            };
            Arc::as_ptr(data)
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_rule_view_import_media(view: &NativeRuleView<'_>) -> *mut MediaList {
    let media = match view.rule {
        RuleRef::Shared(rule, list) => list
            .import_media
            .borrow_mut()
            .entry(view.rule.identity())
            .or_insert_with(|| MediaList::new(rule.media_data()))
            .clone(),
        RuleRef::Materialized(rule) => {
            let RulePayload::Import { media, .. } = &rule.payload else {
                unreachable!()
            };
            media.clone()
        }
    };
    Box::into_raw(Box::new(media))
}

/// Materialize a facade's import rule, including one first exposed after detachment. `identity` must identify this
/// import, and `media` must be its loading state.
#[unsafe(no_mangle)]
pub extern "C" fn rust_rule_materialize_import(
    identity: u64,
    data: crate::css::ffi_support::ArcRef<'_, ImportRuleData>,
    media: &MediaList,
) -> *const NativeRule {
    let data = data.to_arc();
    let scope = data.scope.clone();
    std::rc::Rc::into_raw(NativeRule::with_identity(
        identity,
        NativeRuleType::Import,
        RulePayload::Import {
            data,
            media: media.clone(),
            scope,
        },
        None,
        None,
    ))
}

/// Visits the families that an @font-feature-values or @font-palette-values rule declares values for.
///
/// # Safety
/// `visit` must accept `context`, and must not retain the borrowed text.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_rule_view_visit_font_values_families(
    view: &NativeRuleView<'_>,
    context: *mut std::ffi::c_void,
    visit: unsafe extern "C" fn(*mut std::ffi::c_void, FfiUtf16View),
) {
    let visit_all = |families: &[CssString]| {
        for family in families {
            // SAFETY: Guaranteed by the caller.
            unsafe { visit(context, FfiUtf16View::from_utf16(family.units())) };
        }
    };
    match view.rule.font_feature_values() {
        Some(values) => visit_all(&values.families),
        None => visit_all(&font_palette_values_families(
            &view
                .rule
                .descriptors()
                .expect("a @font-palette-values rule has descriptors"),
        )),
    }
}

impl NativeRuleView<'_> {
    /// Each keyframe block of the `@keyframes` rule this views: its keys and its declarations.
    pub(crate) fn for_each_keyframe(&self, mut visit: impl FnMut(&[f64], SharedDeclarationBlock)) {
        assert!(self.rule.rule_type() == NativeRuleType::Keyframes);
        let _ = self.rule.visit_children(&mut |frame| {
            let (keys, declarations) = frame.keyframe();
            visit(keys, declarations);
            ControlFlow::Continue(())
        });
    }
}

impl<'a> RuleRef<'a> {
    pub(crate) fn change_needs_style_environment_bump(self) -> bool {
        match self.rule_type() {
            NativeRuleType::Style
            | NativeRuleType::Media
            | NativeRuleType::Supports
            | NativeRuleType::Container
            | NativeRuleType::Scope
            | NativeRuleType::StartingStyle
            | NativeRuleType::LayerBlock => self
                .visit_children(&mut |child| {
                    if child.change_needs_style_environment_bump() {
                        ControlFlow::Break(())
                    } else {
                        ControlFlow::Continue(())
                    }
                })
                .is_break(),
            NativeRuleType::NestedDeclarations
            | NativeRuleType::Property
            | NativeRuleType::LayerStatement
            | NativeRuleType::Keyframes
            | NativeRuleType::FontFace
            | NativeRuleType::Function
            | NativeRuleType::CounterStyle
            | NativeRuleType::FontFeatureValues
            | NativeRuleType::FontPaletteValues => false,
            _ => true,
        }
    }

    pub(crate) fn function_signature(self) -> Option<Arc<FunctionSignature>> {
        match self {
            Self::Materialized(rule) => match &rule.payload {
                RulePayload::Function(signature) => Some(signature.clone()),
                _ => None,
            },
            Self::Shared(rule, _) => rule.function_signature(),
        }
    }

    pub(crate) fn descriptors(self) -> Option<StaticArc<DescriptorBlockData>> {
        match self {
            Self::Materialized(rule) => match &rule.payload {
                RulePayload::FontFace(block)
                | RulePayload::FunctionDeclarations(block)
                | RulePayload::Page { descriptors: block, .. } => Some(block.data()),
                RulePayload::CounterStyle(rule) => Some(rule.descriptors()),
                RulePayload::FontPaletteValues(rule) => Some(rule.descriptors()),
                _ => None,
            },
            Self::Shared(rule, _) => rule.descriptors(),
        }
    }

    pub(super) fn keyframe(self) -> (&'a [f64], SharedDeclarationBlock) {
        match self {
            Self::Materialized(rule) => {
                let RulePayload::Keyframe(frame) = &rule.payload else {
                    unreachable!()
                };
                (frame.keys(), frame.declarations())
            }
            Self::Shared(rule, _) => {
                let frame = rule.keyframe().unwrap();
                (&frame.keys, frame.declarations.clone())
            }
        }
    }
    pub(crate) fn rule_type(self) -> NativeRuleType {
        match self {
            Self::Materialized(rule) => rule.rule_type,
            Self::Shared(rule, _) => rule.rule_type(),
        }
    }

    pub(crate) fn identity(self) -> u64 {
        match self {
            Self::Materialized(rule) => rule.identity,
            Self::Shared(rule, list) => list.identity_for(rule.local_identity()),
        }
    }

    pub(crate) fn internal_layer_name(self) -> Option<Cow<'a, [u16]>> {
        let name = match self {
            Self::Materialized(rule) => match &rule.payload {
                RulePayload::LayerNames(names) if rule.rule_type == NativeRuleType::LayerBlock => {
                    names.names[0].units()
                }
                RulePayload::Import { data, .. } => data.layer.as_ref()?.units(),
                _ => return None,
            },
            Self::Shared(rule, _) => rule.layer_name()?,
        };
        if !name.is_empty() {
            return Some(Cow::Borrowed(name));
        }
        let mut buffer = [0_u16; 21];
        let mut start = buffer.len();
        let mut identity = self.identity();
        loop {
            start -= 1;
            buffer[start] = u16::from(b'0') + (identity % 10) as u16;
            identity /= 10;
            if identity == 0 {
                break;
            }
        }
        start -= 1;
        buffer[start] = u16::from(b'#');
        Some(Cow::Owned(buffer[start..].to_vec()))
    }

    pub(crate) fn font_feature_values(self) -> Option<Arc<FontFeatureValuesData>> {
        match self {
            Self::Materialized(rule) => match &rule.payload {
                RulePayload::FontFeatureValues(values) => Some(values.snapshot()),
                _ => None,
            },
            Self::Shared(rule, _) => rule.font_feature_values(),
        }
    }

    pub(crate) fn definition_name(self) -> Option<CssString> {
        match self {
            Self::Materialized(rule) => match &rule.payload {
                RulePayload::Property(property) => Some(property.name.clone()),
                RulePayload::Keyframes(name) => Some(name.borrow().clone()),
                RulePayload::CounterStyle(rule) => Some(rule.name()),
                RulePayload::FontPaletteValues(rule) => Some(rule.name()),
                RulePayload::PositionTry { name, .. } => Some(name.clone()),
                _ => None,
            },
            Self::Shared(rule, _) => rule.definition_name(),
        }
    }

    pub(crate) fn layer_names(self) -> Option<&'a LayerNames> {
        match self {
            Self::Materialized(rule) => match &rule.payload {
                RulePayload::LayerNames(names) => Some(names),
                _ => None,
            },
            Self::Shared(rule, _) => rule.layer_names(),
        }
    }

    pub(crate) fn container(self) -> Option<&'a Arc<ContainerConditionsData>> {
        match self {
            Self::Materialized(rule) => match &rule.payload {
                RulePayload::Container(container) => Some(container),
                _ => None,
            },
            Self::Shared(rule, _) => rule.container(),
        }
    }

    pub(crate) fn condition_holds(self, environment: MediaEnvironment<'_>) -> bool {
        if !self.supports_hold() {
            return false;
        }
        if self.rule_type() == NativeRuleType::Media {
            self.evaluate_media(environment)
        } else if self.rule_type() == NativeRuleType::Import {
            self.media_matches()
        } else {
            true
        }
    }

    pub(crate) fn supports_hold(self) -> bool {
        let condition = match self {
            Self::Materialized(rule) => match &rule.payload {
                RulePayload::Supports(condition) => Some(condition),
                RulePayload::Import { data, .. } => data.supports.as_ref(),
                _ => None,
            },
            Self::Shared(rule, _) => rule.supports(),
        };
        condition.is_none_or(|condition| condition.evaluate_supports() == Some(super::MatchResult::True))
    }

    pub(crate) fn cached_condition_holds(self) -> bool {
        self.supports_hold()
            && (!matches!(self.rule_type(), NativeRuleType::Media | NativeRuleType::Import) || self.media_matches())
    }

    pub(crate) fn media_matches(self) -> bool {
        match self {
            Self::Materialized(rule) => match &rule.payload {
                RulePayload::Media { list, .. } | RulePayload::Import { media: list, .. } => list.matches(),
                _ => unreachable!(),
            },
            Self::Shared(rule, list) => {
                if rule.rule_type() == NativeRuleType::Import
                    && let Some(media) = list.import_media.borrow().get(&self.identity())
                {
                    return media.matches();
                }
                let results = list.media_results.borrow();
                results.get(&self.identity()).map_or_else(
                    || rule.media().unwrap().queries.is_empty(),
                    |result| result.matches.is_empty() || result.matches.iter().any(|matches| *matches),
                )
            }
        }
    }

    pub(crate) fn media_data(self) -> StaticArc<crate::css::media_list::MediaListData> {
        match self {
            Self::Materialized(rule) => match &rule.payload {
                RulePayload::Media { list } => list.data(),
                _ => unreachable!(),
            },
            Self::Shared(rule, _) => rule.media_data(),
        }
    }

    pub(crate) fn matches_dark_color_scheme(self, environment: MediaEnvironment<'_>) -> bool {
        match self {
            Self::Materialized(rule) => match &rule.payload {
                RulePayload::Media { list } => list.matches_dark_color_scheme(environment),
                _ => unreachable!(),
            },
            Self::Shared(rule, list) => list.media_results.borrow().get(&self.identity()).is_some_and(|result| {
                rule.media()
                    .unwrap()
                    .matches_dark_color_scheme(&result.matches, environment)
            }),
        }
    }

    pub(crate) fn evaluate_media(self, environment: MediaEnvironment<'_>) -> bool {
        match self {
            Self::Materialized(rule) => match &rule.payload {
                RulePayload::Media { list, .. } | RulePayload::Import { media: list, .. } => list.evaluate(environment),
                _ => unreachable!(),
            },
            Self::Shared(rule, list) => {
                let mut results = list.media_results.borrow_mut();
                let result = results.entry(self.identity()).or_default();
                result.matches.clear();
                result.matches.extend(
                    rule.media()
                        .unwrap()
                        .queries
                        .iter()
                        .map(|query| query.matches_media(environment)),
                );
                result.matches.is_empty() || result.matches.iter().any(|matches| *matches)
            }
        }
    }

    pub(crate) fn namespace(self) -> Option<StaticArc<NamespaceRuleData>> {
        match self {
            Self::Materialized(rule) => match &rule.payload {
                RulePayload::Namespace(namespace) => Some(namespace.clone()),
                _ => None,
            },
            Self::Shared(rule, _) => rule.namespace().cloned(),
        }
    }

    pub(crate) fn selectors(self) -> Option<RustParsedSelectorList> {
        match self {
            Self::Materialized(rule) => match &rule.payload {
                RulePayload::Style(style) => Some(style.selectors()),
                _ => None,
            },
            Self::Shared(rule, _) => rule.selectors(),
        }
    }

    pub(crate) fn scope(self) -> Option<Arc<ScopeSelectors>> {
        match self {
            Self::Materialized(rule) => match &rule.payload {
                RulePayload::Scope(scope) => Some(scope.borrow().clone()),
                RulePayload::Import { scope: Some(scope), .. } => Some(scope.clone()),
                _ => None,
            },
            Self::Shared(rule, _) => rule.scope(),
        }
    }

    pub(crate) fn cascade_declarations(self) -> Option<SharedDeclarationBlock> {
        match self {
            Self::Materialized(rule) => rule.cascade_declarations(),
            Self::Shared(rule, _) => rule.cascade_declarations(),
        }
    }

    /// The declarations of a `@position-try` rule.
    pub(crate) fn position_try_declarations(self) -> Option<SharedDeclarationBlock> {
        match self {
            Self::Materialized(rule) => match &rule.payload {
                RulePayload::PositionTry { declarations, .. } => Some(declarations.data()),
                _ => None,
            },
            Self::Shared(rule, _) => rule.position_try_declarations(),
        }
    }

    pub(crate) fn visit_children(self, visit: &mut impl FnMut(RuleRef<'_>) -> ControlFlow<()>) -> ControlFlow<()> {
        match self {
            Self::Materialized(rule) => match rule.children.get() {
                Some(children) => children.visit_rules(visit),
                None => ControlFlow::Continue(()),
            },
            Self::Shared(rule, base) => rule.visit_children(&mut |child| visit(Self::Shared(child, base))),
        }
    }
}

impl NativeRuleList {
    pub(crate) fn visit_descendant_rules(
        &self,
        visit: &mut impl FnMut(RuleRef<'_>) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        fn walk(rule: RuleRef<'_>, visit: &mut impl FnMut(RuleRef<'_>) -> ControlFlow<()>) -> ControlFlow<()> {
            visit(rule)?;
            rule.visit_children(&mut |child| walk(child, visit))
        }
        self.visit_rules(&mut |rule| walk(rule, visit))
    }

    /// Visits the rules of [`Self::visit_rules`] a media evaluation reaches while the media of the list's sheet holds
    /// as it did: those that are, or hold, a `@media` or `@import` rule.
    pub(crate) fn visit_media_holding_rules(
        &self,
        visit: &mut impl FnMut(RuleRef<'_>) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        // A rule the CSSOM exposed or edited may hold a `@media` rule the parse did not.
        if self.rules.borrow().is_some() || !self.exposed_rules.borrow().is_empty() {
            return self.visit_rules(visit);
        }
        let parsed = self.parsed_source.borrow();
        let Some(parsed) = parsed.as_ref() else {
            return ControlFlow::Continue(());
        };
        parsed.visit_media_holding_rules(&mut |rule| visit(RuleRef::Shared(rule, self)))
    }

    pub(crate) fn visit_rules(&self, visit: &mut impl FnMut(RuleRef<'_>) -> ControlFlow<()>) -> ControlFlow<()> {
        if let Some(rules) = self.rules.borrow().as_ref() {
            for rule in rules {
                visit(RuleRef::Materialized(rule))?;
            }
            return ControlFlow::Continue(());
        }
        let parsed = self.parsed_source.borrow();
        let exposed = self.exposed_rules.borrow();
        let mut index = 0;
        parsed.as_ref().unwrap().visit_rules(&mut |rule| {
            let rule = match exposed.get(&index) {
                Some(rule) => RuleRef::Materialized(rule),
                None => RuleRef::Shared(rule, self),
            };
            index += 1;
            visit(rule)
        })
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_rule_list_descriptor_snapshot(list: &NativeRuleList, identity: u64) -> *mut FfiDescriptorBlock {
    let mut result = std::ptr::null_mut();
    let _ = list.visit_descendant_rules(&mut |rule| {
        if rule.identity() != identity {
            return ControlFlow::Continue(());
        }
        result = Box::into_raw(Box::new(FfiDescriptorBlock::new(rule.descriptors().unwrap())));
        ControlFlow::Break(())
    });
    result
}

/// # Safety
/// The callback must not mutate the list or retain the borrowed view.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_rule_list_visit_font_rules(
    list: &NativeRuleList,
    context: *const std::ffi::c_void,
    visit: unsafe extern "C" fn(*const std::ffi::c_void, &NativeRuleView<'_>),
) {
    // A constructed sheet can be adopted by many shadow roots. Until CSSOM exposes
    // or edits a rule, the parse tells us whether there can be any fonts to visit.
    if list.shared_contents().is_some_and(|sheet| !sheet.has_font_rules) {
        return;
    }
    let _ = list.visit_descendant_rules(&mut |rule| {
        if matches!(
            rule.rule_type(),
            NativeRuleType::FontFace | NativeRuleType::FontFeatureValues | NativeRuleType::FontPaletteValues
        ) {
            unsafe {
                visit(context, &NativeRuleView { rule, containers: &[] });
            }
        }
        ControlFlow::Continue(())
    });
}

/// # Safety
/// The callback must not mutate the rule list or retain the borrowed view.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_rule_list_visit_rule_data(
    list: &NativeRuleList,
    context: *const std::ffi::c_void,
    visit: unsafe extern "C" fn(*const std::ffi::c_void, &NativeRuleView<'_>) -> bool,
) {
    let _ = list.visit_rules(&mut |rule| {
        if unsafe { visit(context, &NativeRuleView { rule, containers: &[] }) } {
            ControlFlow::Continue(())
        } else {
            ControlFlow::Break(())
        }
    });
}
