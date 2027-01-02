/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! CSS selector serialization.

use super::rule::NativeRuleList;
use super::selector::{
    AnPlusBPattern, AttributeCaseType, AttributeMatchType, Combinator, NamespaceType, PseudoClassParameterType,
    PseudoElementType, PseudoElementValue, QualifiedName, Selector, SelectorListView, SimpleSelector,
    TransitionNameSelector,
};
use super::selector_parser::RustParsedSelectorList;
use super::serialize::{StringUnits, TextSink, serialize_a_string, serialize_an_identifier};

struct NamespaceContext<'a> {
    has_default_namespace: bool,
    prefixes_mapping_to_default: &'a [&'a [u16]],
}

fn push_units(sink: &mut TextSink, units: &[u16]) {
    for &unit in units {
        sink.push_code_unit(unit);
    }
}

/// The name `atom` names, which the selector naming it leases.
fn name_text(atom: crate::css::style::index::StyleAtomID) -> super::retained_fly_string::RetainedUtf16FlyString {
    crate::css::style::process_atoms()
        .text(atom)
        .unwrap_or_else(super::retained_fly_string::RetainedUtf16FlyString::none)
}

fn serialize_identifier<'a>(sink: &mut TextSink, value: impl Into<super::css_tokenizer::TokenizerInput<'a>>) {
    super::serialize::with_fly_string_units(value, |units| serialize_an_identifier(sink, &units));
}

fn maps_to_default(qualified_name: &QualifiedName, context: &NamespaceContext<'_>) -> bool {
    context.has_default_namespace
        && qualified_name.namespace_type == NamespaceType::Named
        && context.prefixes_mapping_to_default.iter().any(|prefix| {
            let namespace = name_text(qualified_name.namespace);
            let namespace = super::css_tokenizer::TokenizerInput::from(&namespace);
            prefix.len() == namespace.len()
                && prefix
                    .iter()
                    .enumerate()
                    .all(|(index, &unit)| unit == namespace.code_unit_at(index))
        })
}

fn should_skip_universal(qualified_name: &QualifiedName, context: &NamespaceContext<'_>) -> bool {
    qualified_name.namespace_type == NamespaceType::Default
        || (qualified_name.namespace_type == NamespaceType::Any && !context.has_default_namespace)
        || maps_to_default(qualified_name, context)
}

fn serialize_qualified_name(
    sink: &mut TextSink,
    qualified_name: &QualifiedName,
    is_universal: bool,
    context: &NamespaceContext<'_>,
) {
    if qualified_name.namespace_type == NamespaceType::Named && !maps_to_default(qualified_name, context) {
        serialize_identifier(sink, &name_text(qualified_name.namespace));
        sink.push_ascii("|");
    } else if qualified_name.namespace_type == NamespaceType::Any && context.has_default_namespace {
        sink.push_ascii("*|");
    }
    if qualified_name.namespace_type == NamespaceType::None {
        sink.push_ascii("|");
    }
    if is_universal {
        sink.push_ascii("*");
    } else {
        serialize_identifier(sink, &name_text(qualified_name.name));
    }
}

fn serialize_an_plus_b(sink: &mut TextSink, pattern: AnPlusBPattern) {
    if pattern.step_size == 0 {
        sink.push_ascii(&pattern.offset.to_string());
        return;
    }
    match pattern.step_size {
        1 => sink.push_ascii("n"),
        -1 => sink.push_ascii("-n"),
        value => {
            sink.push_ascii(&value.to_string());
            sink.push_ascii("n");
        }
    }
    if pattern.offset > 0 {
        sink.push_ascii("+");
        sink.push_ascii(&pattern.offset.to_string());
    } else if pattern.offset < 0 {
        sink.push_ascii(&pattern.offset.to_string());
    }
}

fn serialize_selector_list(sink: &mut TextSink, selectors: SelectorListView<'_>, context: &NamespaceContext<'_>) {
    sink.push_separated(selectors.iter(), ", ", |sink, selector| {
        serialize_selector(sink, selector, context);
    });
}

fn serialize_simple_selector(sink: &mut TextSink, selector: &SimpleSelector, context: &NamespaceContext<'_>) {
    match selector {
        SimpleSelector::Universal(qualified_name) => serialize_qualified_name(sink, qualified_name, true, context),
        SimpleSelector::TagName(qualified_name) => serialize_qualified_name(sink, qualified_name, false, context),
        SimpleSelector::Id(name) => {
            sink.push_ascii("#");
            serialize_identifier(sink, &name_text(name.name));
        }
        SimpleSelector::Class(name) => {
            sink.push_ascii(".");
            serialize_identifier(sink, &name_text(name.name));
        }
        SimpleSelector::Attribute(attribute) => {
            sink.push_ascii("[");
            match attribute.qualified_name.namespace_type {
                NamespaceType::Named => {
                    serialize_identifier(sink, &name_text(attribute.qualified_name.namespace));
                    sink.push_ascii("|");
                }
                NamespaceType::Any => sink.push_ascii("*|"),
                NamespaceType::Default | NamespaceType::None => {}
            }
            serialize_identifier(sink, &name_text(attribute.qualified_name.name));
            if attribute.match_type != AttributeMatchType::HasAttribute {
                sink.push_ascii(match attribute.match_type {
                    AttributeMatchType::HasAttribute => unreachable!(),
                    AttributeMatchType::ExactValue => "=",
                    AttributeMatchType::ContainsWord => "~=",
                    AttributeMatchType::ContainsString => "*=",
                    AttributeMatchType::StartsWithSegment => "|=",
                    AttributeMatchType::StartsWithString => "^=",
                    AttributeMatchType::EndsWithString => "$=",
                });
                serialize_a_string(sink, &StringUnits::Utf16(attribute.value));
                match attribute.case_type {
                    AttributeCaseType::Sensitive => sink.push_ascii(" s"),
                    AttributeCaseType::Insensitive => sink.push_ascii(" i"),
                    AttributeCaseType::Default => {}
                }
            }
            sink.push_ascii("]");
        }
        SimpleSelector::PseudoClass(pseudo_class) => {
            sink.push_ascii(":");
            sink.push_ascii(pseudo_class.pseudo_class.name());
            let metadata = pseudo_class.pseudo_class.metadata();
            let has_arguments = metadata.is_valid_as_function
                && (!metadata.is_valid_as_identifier
                    || !pseudo_class.argument_selector_list.is_empty()
                    || !pseudo_class.levels.is_empty());
            if !has_arguments {
                return;
            }
            sink.push_ascii("(");
            match metadata.parameter_type {
                PseudoClassParameterType::None => {}
                PseudoClassParameterType::AnPlusB => {
                    serialize_an_plus_b(sink, pseudo_class.an_plus_b_pattern);
                }
                PseudoClassParameterType::AnPlusBOf => {
                    serialize_an_plus_b(sink, pseudo_class.an_plus_b_pattern);
                    if !pseudo_class.argument_selector_list.is_empty() {
                        sink.push_ascii(" of ");
                        serialize_selector_list(sink, pseudo_class.argument_selector_list, context);
                    }
                }
                PseudoClassParameterType::CompoundSelector
                | PseudoClassParameterType::ForgivingSelectorList
                | PseudoClassParameterType::RelativeSelectorList
                | PseudoClassParameterType::SelectorList => {
                    serialize_selector_list(sink, pseudo_class.argument_selector_list, context);
                }
                PseudoClassParameterType::String => {
                    serialize_a_string(sink, &StringUnits::Utf16(pseudo_class.identifier.unwrap()));
                }
                PseudoClassParameterType::Ident => {
                    serialize_identifier(sink, pseudo_class.identifier.unwrap());
                }
                PseudoClassParameterType::LanguageRanges => {
                    sink.push_separated(pseudo_class.languages.iter(), ", ", |sink, language| {
                        if language.is_string {
                            serialize_a_string(sink, &StringUnits::Utf16(language.value));
                        } else {
                            serialize_identifier(sink, language.value);
                        }
                    });
                }
                PseudoClassParameterType::LevelList => {
                    sink.push_separated(pseudo_class.levels.iter(), ", ", |sink, level| {
                        sink.push_ascii(&level.to_string());
                    });
                }
                PseudoClassParameterType::ViewTransitionTypeList => {
                    sink.push_separated(pseudo_class.view_transition_types.iter(), ", ", |sink, name| {
                        serialize_identifier(sink, name);
                    });
                }
            }
            sink.push_ascii(")");
        }
        SimpleSelector::PseudoElement(pseudo_element) => {
            sink.push_ascii("::");
            if let Some(name) = pseudo_element.serialized_name {
                serialize_identifier(sink, name);
            } else {
                sink.push_ascii(pseudo_element.pseudo_element.name());
            }
            match &pseudo_element.value {
                PseudoElementValue::None => {}
                // NB: A part with another name is a ::details-content that a pseudo-element follows.
                _ if pseudo_element.pseudo_element == PseudoElementType::Part
                    && pseudo_element.serialized_name.is_some() => {}
                PseudoElementValue::CompoundSelector(selector) => {
                    sink.push_ascii("(");
                    serialize_selector(sink, *selector, context);
                    sink.push_ascii(")");
                }
                PseudoElementValue::Identifiers(identifiers) => {
                    sink.push_ascii("(");
                    sink.push_separated(identifiers.iter(), " ", |sink, identifier| {
                        serialize_identifier(sink, identifier);
                    });
                    sink.push_ascii(")");
                }
                PseudoElementValue::Universal => sink.push_ascii("(*)"),
                PseudoElementValue::TransitionName(argument) => {
                    sink.push_ascii("(");
                    match &argument.name {
                        TransitionNameSelector::Universal => sink.push_ascii("*"),
                        TransitionNameSelector::Name(name) => serialize_identifier(sink, *name),
                    }
                    for class_name in argument.classes.iter() {
                        sink.push_ascii(".");
                        serialize_identifier(sink, class_name);
                    }
                    sink.push_ascii(")");
                }
            }
        }
        SimpleSelector::Nesting(_) => sink.push_ascii("&"),
        SimpleSelector::Invalid(source) => push_units(sink, source),
    }
}

fn serialize_selector(sink: &mut TextSink, selector: Selector<'_>, context: &NamespaceContext<'_>) {
    let compounds = selector.compound_selectors();
    if let Some(first) = compounds.first() {
        sink.push_ascii(match first.combinator {
            Combinator::ImmediateChild => "> ",
            Combinator::NextSibling => "+ ",
            Combinator::SubsequentSibling => "~ ",
            Combinator::Column => "|| ",
            Combinator::None | Combinator::Descendant | Combinator::PseudoElement => "",
        });
    }
    for (index, compound) in compounds.iter().enumerate() {
        if compound.simple_selectors.len() == 1
            && let Some(SimpleSelector::Universal(qualified_name)) = compound.simple_selectors.first()
        {
            let followed_by_pseudo = compounds
                .get(index + 1)
                .is_some_and(|next| next.combinator == Combinator::PseudoElement);
            if !(compound.is_implicit_universal_anchor
                || followed_by_pseudo && should_skip_universal(&qualified_name, context))
            {
                serialize_simple_selector(
                    sink,
                    &compound.simple_selectors.first().expect("one simple selector"),
                    context,
                );
            }
        } else {
            let mut simple_selectors = compound.simple_selectors.iter();
            if let Some(next) = compounds.get(index + 1)
                && let Some(SimpleSelector::PseudoElement(element)) = next.simple_selectors.first()
                && element
                    .serialized_name
                    .and_then(super::selector_parser::meter_value_state)
                    .is_some()
            {
                simple_selectors.next_back();
            }
            for simple in simple_selectors {
                let simple = &simple;
                if let SimpleSelector::Universal(qualified_name) = simple
                    && (compound.is_implicit_universal_anchor || should_skip_universal(qualified_name, context))
                {
                    continue;
                }
                serialize_simple_selector(sink, simple, context);
            }
        }
        if let Some(next) = compounds.get(index + 1) {
            sink.push_ascii(match next.combinator {
                Combinator::Descendant => " ",
                Combinator::ImmediateChild => " > ",
                Combinator::NextSibling => " + ",
                Combinator::SubsequentSibling => " ~ ",
                Combinator::Column => " || ",
                Combinator::None | Combinator::PseudoElement => "",
            });
        }
    }
}

/// https://drafts.csswg.org/cssom/#serialize-a-group-of-selectors, of a sheet with the rules `sheet_rules`, whose
/// namespaces the selectors name.
pub fn serialize_a_group_of_selectors(
    selectors: &RustParsedSelectorList,
    sheet_rules: Option<&NativeRuleList>,
) -> ak::Utf16String {
    let namespaces = sheet_rules.and_then(NativeRuleList::namespace_context);
    let namespaces = namespaces.as_deref();
    let context = NamespaceContext {
        has_default_namespace: namespaces.is_some_and(|namespaces| namespaces.default_namespace().is_some()),
        prefixes_mapping_to_default: &namespaces.map_or_else(Vec::new, |namespaces| {
            namespaces.prefixes_of_the_default_namespace().collect()
        }),
    };
    // To serialize a group of selectors serialize each selector in the group of selectors and then serialize a
    // comma-separated list of these serializations.
    let mut sink = TextSink::new();
    sink.push_separated(selectors.selectors.iter(), ", ", |sink, selector| {
        serialize_selector(sink, selector, &context);
    });
    sink.into_utf16_string()
}

/// The serialization of a selector that names no namespaces, as a style sheet that declares none serializes it.
pub fn serialize_selector_ref(selector: &super::selector::SelectorRef) -> ak::Utf16String {
    let mut sink = TextSink::new();
    serialize_selector(
        &mut sink,
        selector.view(),
        &NamespaceContext {
            has_default_namespace: false,
            prefixes_mapping_to_default: &[],
        },
    );
    ak::Utf16String::from_utf16(&sink.into_utf16())
}

#[cfg(test)]
pub(super) fn serialize_selector_without_namespaces(selector: &super::selector::SelectorRef) -> Vec<u16> {
    serialize_selector_ref(selector).to_utf16().into_owned()
}
