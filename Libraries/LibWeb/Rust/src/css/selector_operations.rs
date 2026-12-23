/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Queries and transformations over Rust-owned CSS selectors.

use super::css_tokenizer::{ParserTokenKind, tokenize_for_parser};
use super::selector::{Combinator, PseudoClassType, PseudoElementType};
use super::selector_arena::{
    PseudoElementValue as ArenaPseudoElementValue, Selector as ArenaSelector, SimpleSelector as ArenaSimpleSelector,
    SimpleView,
};
use super::selector_parser::StyleNestingParent;
use super::selector_tree::{
    CompiledSelector, CompoundSelector, PseudoClassSelector, PseudoElementValue, SelectorList, SimpleSelector,
};

fn pseudo_class(pseudo_class: PseudoClassType, arguments: SelectorList) -> SimpleSelector {
    SimpleSelector::PseudoClass(Box::new(PseudoClassSelector {
        pseudo_class,
        an_plus_b_pattern: Default::default(),
        argument_selector_list: arguments,
        languages: Box::new([]),
        direction: None,
        identifier: None,
        identifier_identity: crate::css::style::index::StyleAtomID::NONE,
        levels: Box::new([]),
        is_forgiving: false,
    }))
}

fn scope_selector() -> CompiledSelector {
    CompiledSelector::new(Box::new([CompoundSelector {
        combinator: Combinator::None,
        is_implicit_universal_anchor: false,
        simple_selectors: smallvec::smallvec![pseudo_class(PseudoClassType::Scope, Box::new([]))],
    }]))
}

/// `:where(:scope)`, which matches the scoping root and adds no specificity.
pub(crate) fn scope_root_anchor() -> SimpleSelector {
    pseudo_class(PseudoClassType::Where, Box::new([scope_selector()]))
}

pub(crate) fn scope_root_selector_list() -> SelectorList {
    Box::new([CompiledSelector::new(Box::new([CompoundSelector {
        combinator: Combinator::None,
        is_implicit_universal_anchor: false,
        simple_selectors: smallvec::smallvec![scope_root_anchor()],
    }]))])
}

fn invalid_selector_names_nesting(source: &[u16]) -> bool {
    tokenize_for_parser(source)
        .iter()
        .any(|token| matches!(token.kind, ParserTokenKind::Delim(value) if value == u32::from(b'&')))
}

pub(crate) fn contains_nesting(selector: &CompiledSelector) -> bool {
    selector.compound_selectors().iter().any(|compound| {
        compound.simple_selectors.iter().any(|simple| match simple {
            SimpleSelector::Nesting => true,
            SimpleSelector::PseudoClass(pseudo_class) => {
                pseudo_class.argument_selector_list.iter().any(contains_nesting)
            }
            SimpleSelector::Invalid(source) => invalid_selector_names_nesting(source.as_ref()),
            _ => false,
        })
    })
}

pub(crate) fn contains_pseudo_class(selector: &CompiledSelector, expected: PseudoClassType) -> bool {
    selector.compound_selectors().iter().any(|compound| {
        compound.simple_selectors.iter().any(|simple| {
            let SimpleSelector::PseudoClass(pseudo_class) = simple else {
                return false;
            };
            pseudo_class.pseudo_class == expected
                || pseudo_class
                    .argument_selector_list
                    .iter()
                    .any(|selector| contains_pseudo_class(selector, expected))
        })
    })
}

fn any_simple(selector: &CompiledSelector, predicate: &impl Fn(&SimpleSelector) -> bool) -> bool {
    selector
        .compound_selectors()
        .iter()
        .any(|compound| compound.simple_selectors.iter().any(predicate))
}

// https://drafts.csswg.org/css-conditional-4/#support-definition
// A CSS processor is considered to support a CSS selector if it accepts that all aspects of that selector,
// recursively, (rather than considering any of its syntax to be unknown or invalid) and that selector doesn’t
// contain unknown -webkit- pseudo-elements.
pub(crate) fn contains_unsupported_selector(selector: &CompiledSelector) -> bool {
    fn visit(selector: &CompiledSelector, allow_pseudo_elements: bool) -> bool {
        any_simple(selector, &|simple| match simple {
            SimpleSelector::Invalid(..) => true,
            SimpleSelector::PseudoElement(pseudo_element) => {
                !allow_pseudo_elements
                    || pseudo_element.pseudo_element == PseudoElementType::UnknownWebKit
                    || matches!(&pseudo_element.value, PseudoElementValue::CompoundSelector(selector)
                        if visit(selector, false))
            }
            SimpleSelector::PseudoClass(pseudo_class) => pseudo_class
                .argument_selector_list
                .iter()
                .any(|selector| visit(selector, false)),
            _ => false,
        })
    }
    visit(selector, true)
}

pub(crate) fn contains_named_namespace(selector: ArenaSelector<'_>) -> bool {
    selector.compounds().any(|compound| {
        compound.simple_selectors.iter().any(|simple| match simple {
            ArenaSimpleSelector::Universal(name) | ArenaSimpleSelector::TagName(name) => {
                name.namespace_type == super::selector::NamespaceType::Named
            }
            ArenaSimpleSelector::Attribute(attribute) => {
                attribute.qualified_name.namespace_type == super::selector::NamespaceType::Named
            }
            ArenaSimpleSelector::PseudoClass(pseudo_class) => {
                pseudo_class.argument_selector_list.iter().any(contains_named_namespace)
            }
            ArenaSimpleSelector::PseudoElement(pseudo_element) => match pseudo_element.value {
                ArenaPseudoElementValue::CompoundSelector(selector) => contains_named_namespace(selector),
                _ => false,
            },
            _ => false,
        })
    })
}

pub(crate) fn invalid_for_has(selector: &CompiledSelector) -> bool {
    any_simple(selector, &|simple| match simple {
        SimpleSelector::PseudoElement(_) => true,
        SimpleSelector::PseudoClass(pseudo_class) => {
            pseudo_class.pseudo_class == PseudoClassType::Has
                || pseudo_class.argument_selector_list.iter().any(invalid_for_has)
        }
        _ => false,
    })
}

fn absolutize(selector: &CompiledSelector, replacement: &SimpleSelector) -> Option<CompiledSelector> {
    if !contains_nesting(selector) {
        return Some(CompiledSelector::new(selector.to_compounds()));
    }
    let mut compounds = selector.to_compounds();
    for compound in &mut compounds {
        let mut simples = Vec::with_capacity(compound.simple_selectors.len());
        for simple in &compound.simple_selectors {
            match simple {
                SimpleSelector::Nesting => simples.push(replacement.clone()),
                SimpleSelector::PseudoClass(pseudo_class) => {
                    let mut pseudo_class = pseudo_class.clone();
                    let mut arguments = Vec::with_capacity(pseudo_class.argument_selector_list.len());
                    for argument in &pseudo_class.argument_selector_list {
                        match absolutize(argument, replacement) {
                            Some(argument) => arguments.push(argument),
                            None if pseudo_class.is_forgiving => {}
                            None => return None,
                        }
                    }
                    pseudo_class.argument_selector_list = arguments.into_boxed_slice();
                    if pseudo_class.pseudo_class == PseudoClassType::Has
                        && pseudo_class.argument_selector_list.iter().any(invalid_for_has)
                    {
                        return None;
                    }
                    simples.push(SimpleSelector::PseudoClass(pseudo_class));
                }
                _ => simples.push(simple.clone()),
            }
        }
        compound.simple_selectors = simples.into();
    }
    Some(CompiledSelector::new(compounds))
}

pub(crate) fn relative_to(selector: &CompiledSelector, parent: SimpleSelector) -> CompiledSelector {
    let mut compounds = Vec::with_capacity(selector.compound_selectors().len() + 1);
    compounds.push(CompoundSelector {
        combinator: Combinator::None,
        is_implicit_universal_anchor: false,
        simple_selectors: smallvec::smallvec![parent],
    });
    compounds.extend(
        selector
            .compound_selectors()
            .iter()
            .map(|compound| compound.to_compound()),
    );
    if let Some(second) = compounds.get_mut(1)
        && second.combinator == Combinator::None
    {
        second.combinator = Combinator::Descendant;
    }
    CompiledSelector::new(compounds.into_boxed_slice())
}

/// What a selector query reads of a selector, from one walk of the selector's arena.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SelectorQueryFacts {
    /// Whether the selector contains a pseudo-class whose matching can change while neither the DOM tree version nor
    /// the character data version of the tree does, or the nesting selector, which can stand for one.
    pub(crate) depends_on_other_state: bool,
    /// Whether the selector contains `:empty`, whose matching changes with character data.
    pub(crate) depends_on_character_data: bool,
    /// Whether every element matches the selector, so that a query over a subtree can collect its elements without
    /// matching any of them.
    pub(crate) matches_every_element: bool,
}

/// Whether matching this pseudo-class can only change when the DOM tree version or the character data version of the
/// tree changes, i.e. it depends only on tree structure, attributes and character data. Pseudo-classes that also depend
/// on other state (user interaction, element states like checkedness or validity, navigation, history, custom element
/// upgrades, ...) must not be on this list.
fn pseudo_class_matching_is_covered_by_version_counters(pseudo_class: PseudoClassType) -> bool {
    matches!(
        pseudo_class,
        PseudoClassType::AnyLink // Presence of an href attribute.
            | PseudoClassType::Empty // Child nodes and their character data.
            | PseudoClassType::FirstChild
            | PseudoClassType::FirstOfType
            | PseudoClassType::Has // Container; argument selectors are checked on their own.
            | PseudoClassType::Heading
            | PseudoClassType::Is
            | PseudoClassType::LastChild
            | PseudoClassType::LastOfType
            | PseudoClassType::Link // Matches like :any-link; we treat all links as unvisited.
            | PseudoClassType::Not
            | PseudoClassType::NthChild
            | PseudoClassType::NthLastChild
            | PseudoClassType::NthLastOfType
            | PseudoClassType::NthOfType
            | PseudoClassType::OnlyChild
            | PseudoClassType::OnlyOfType
            | PseudoClassType::Optional
            | PseudoClassType::Required
            | PseudoClassType::Root
            | PseudoClassType::Scope // The scoping root is part of the result cache key.
            | PseudoClassType::Where
    )
}

fn collect_query_facts(selector: ArenaSelector<'_>, facts: &mut SelectorQueryFacts) {
    for compound in selector.compounds() {
        for view in compound.simple_selectors.views() {
            if let SimpleView::Id(_) | SimpleView::Class(_) | SimpleView::TagName(_) | SimpleView::Universal(_) = view {
                continue;
            }
            match view.decode() {
                ArenaSimpleSelector::PseudoClass(pseudo_class) => {
                    facts.depends_on_other_state |=
                        !pseudo_class_matching_is_covered_by_version_counters(pseudo_class.pseudo_class);
                    facts.depends_on_character_data |= pseudo_class.pseudo_class == PseudoClassType::Empty;
                    for argument in pseudo_class.argument_selector_list.iter() {
                        collect_query_facts(argument, facts);
                    }
                }
                ArenaSimpleSelector::Nesting(_) => facts.depends_on_other_state = true,
                ArenaSimpleSelector::Invalid(source) => {
                    facts.depends_on_other_state |= invalid_selector_names_nesting(source);
                }
                _ => {}
            }
        }
    }
}

pub(crate) fn query_facts(selector: ArenaSelector<'_>) -> SelectorQueryFacts {
    let mut facts = SelectorQueryFacts::default();
    collect_query_facts(selector, &mut facts);
    let mut compounds = selector.compounds();
    if let (Some(compound), None) = (compounds.next(), compounds.next())
        && compound.simple_selectors.len() == 1
        && let Some(ArenaSimpleSelector::Universal(name)) = compound.simple_selectors.first()
    {
        facts.matches_every_element = matches!(
            name.namespace_type,
            super::selector::NamespaceType::Any | super::selector::NamespaceType::Default
        );
    }
    facts
}

pub(crate) fn absolutize_selector_list(
    selectors: &SelectorList,
    parent: StyleNestingParent,
    parents: &SelectorList,
) -> Option<SelectorList> {
    if !selectors.iter().any(|selector| {
        contains_nesting(selector)
            || (parent == StyleNestingParent::Scope
                && !matches!(
                    selector
                        .compound_selectors()
                        .first()
                        .map_or(Combinator::None, |compound| compound.combinator),
                    Combinator::None | Combinator::Descendant
                ))
    }) {
        return None;
    }
    let replacement = if parent == StyleNestingParent::Style {
        pseudo_class(PseudoClassType::Is, parents.clone())
    } else {
        pseudo_class(PseudoClassType::Where, Box::new([scope_selector()]))
    };
    Some(
        selectors
            .iter()
            .filter_map(|selector| {
                let first = selector
                    .compound_selectors()
                    .first()
                    .map_or(Combinator::None, |compound| compound.combinator);
                if contains_nesting(selector) {
                    absolutize(selector, &replacement)
                } else if parent == StyleNestingParent::Scope
                    && !matches!(first, Combinator::None | Combinator::Descendant)
                {
                    Some(relative_to(selector, replacement.clone()))
                } else {
                    Some(selector.clone())
                }
            })
            .collect(),
    )
}

pub(crate) fn adapt_scope_end_selector_list(selectors: &SelectorList) -> SelectorList {
    selectors
        .iter()
        .map(|selector| {
            let first = selector
                .compound_selectors()
                .first()
                .map_or(Combinator::None, |compound| compound.combinator);
            if !matches!(first, Combinator::None | Combinator::Descendant)
                || (!contains_nesting(selector) && !contains_pseudo_class(selector, PseudoClassType::Scope))
            {
                relative_to(
                    selector,
                    pseudo_class(PseudoClassType::Where, Box::new([scope_selector()])),
                )
            } else if first == Combinator::Descendant {
                let mut compounds = selector.to_compounds();
                compounds[0].combinator = Combinator::None;
                CompiledSelector::new(compounds)
            } else {
                selector.clone()
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::css_tokenizer::{TokenizerInput, tokenize_for_parser};
    use super::super::parser::component_value::consume_a_list_of_component_values;
    use super::super::selector_parser::{SelectorType, parse_selector_list_from_component_values};
    use super::contains_named_namespace;

    #[test]
    fn query_facts_agree_with_the_parse_tree() {
        use super::{
            contains_nesting, contains_pseudo_class, pseudo_class_matching_is_covered_by_version_counters, query_facts,
        };
        use crate::css::selector::{NamespaceType, PseudoClassType, SelectorListRef, pseudo_class_from_ffi};
        use crate::css::selector_tree::SimpleSelector;

        let sources = [
            "div",
            "*",
            "*|*",
            "|*",
            "* *",
            "*.a",
            "[data-id=\"item\"]",
            ":hover",
            "a:hover > b:focus ~ c:first-child",
            ":not(:is(a:checked, b:where(:disabled)))",
            ":has(> a:empty, + b:nth-child(2n of :required))",
            ":is(:unknown-forgiven, :root)",
            "a::before:hover",
            "::slotted(a:hover)",
            ":host(:focus-within) a",
            ":lang(en):dir(ltr):state(open)",
            "&",
            "a &",
            ":is(a, :not(& b))",
            ":has(> &)",
            ":is(&!, a)",
            ":is(!, a)",
        ];
        for source in sources {
            let units: Vec<_> = source.encode_utf16().collect();
            let values = consume_a_list_of_component_values(tokenize_for_parser(units.as_slice())).unwrap();
            let parsed = parse_selector_list_from_component_values(&values, &[], SelectorType::Standalone)
                .unwrap_or_else(|_| panic!("{source} parses"));
            let list = SelectorListRef::pack(&parsed.selectors);
            for (tree, packed) in parsed.selectors.iter().zip(list.owned()) {
                let facts = query_facts(packed.view());
                let depends_on_other_state = contains_nesting(tree)
                    || (0..=PseudoClassType::Where as u8)
                        .map(pseudo_class_from_ffi)
                        .any(|pseudo_class| {
                            !pseudo_class_matching_is_covered_by_version_counters(pseudo_class)
                                && contains_pseudo_class(tree, pseudo_class)
                        });
                assert_eq!(facts.depends_on_other_state, depends_on_other_state, "{source} state");
                assert_eq!(
                    facts.depends_on_character_data,
                    contains_pseudo_class(tree, PseudoClassType::Empty),
                    "{source} character data"
                );
                let every_element = match tree.compound_selectors().as_slice() {
                    [compound] => matches!(
                        compound.simple_selectors,
                        [SimpleSelector::Universal(name)]
                            if matches!(name.namespace_type, NamespaceType::Any | NamespaceType::Default)
                    ),
                    _ => false,
                };
                assert_eq!(facts.matches_every_element, every_element, "{source} every element");
            }
        }
    }

    #[test]
    fn transformed_lists_own_their_results_after_inputs_are_dropped() {
        use super::{absolutize_selector_list, adapt_scope_end_selector_list};
        use crate::css::selector_parser::StyleNestingParent;
        use crate::css::selector_serialization::serialize_selector_without_namespaces;

        // NB: The parsed trees keep their names live, which the results packed from them lease.
        let trees = std::cell::RefCell::new(Vec::new());
        let parse = |source: &str, kind: SelectorType| -> super::SelectorList {
            let units: Vec<_> = source.encode_utf16().collect();
            let values = consume_a_list_of_component_values(tokenize_for_parser(units.as_slice())).unwrap();
            let parsed = parse_selector_list_from_component_values(&values, &[], kind).unwrap();
            let selectors = parsed
                .selectors
                .iter()
                .map(|selector| crate::css::selector_tree::CompiledSelector::new(selector.to_compounds()))
                .collect();
            trees.borrow_mut().push(parsed);
            selectors
        };
        fn text(selectors: super::SelectorList) -> Vec<Vec<u16>> {
            selectors
                .into_vec()
                .into_iter()
                .map(|selector| {
                    let list = crate::css::selector::SelectorListRef::pack(&[selector]);
                    let selector = crate::css::selector::RustSelector {
                        selector: list.owned().next().unwrap(),
                    };
                    serialize_selector_without_namespaces(&selector)
                })
                .collect()
        }
        let utf16 = |source: &str| source.encode_utf16().collect::<Vec<_>>();
        let empty: super::SelectorList = Box::new([]);
        let parents = parse(".親, #id", SelectorType::Standalone);
        let selectors = parse(".plain, & > .子", SelectorType::Standalone);
        let result = absolutize_selector_list(&selectors, StyleNestingParent::Style, &parents).unwrap();
        drop((parents, selectors));
        assert_eq!(text(result), [".plain", ":is(.親, #id) > .子"].map(utf16));

        let selectors = parse("> .子, :scope .lim, .plain", SelectorType::Relative);
        let result = adapt_scope_end_selector_list(&selectors);
        drop(selectors);
        assert_eq!(
            text(result),
            [":where(:scope) > .子", ":scope .lim", ":where(:scope) .plain"].map(utf16)
        );
        assert!(
            absolutize_selector_list(
                &parse(".plain", SelectorType::Standalone),
                StyleNestingParent::None,
                &empty
            )
            .is_none()
        );

        let selectors = parse("&", SelectorType::Standalone);
        let result = absolutize_selector_list(&selectors, StyleNestingParent::Style, &empty).unwrap();
        drop(selectors);
        assert_eq!(text(result), [utf16(":is()")]);
        let selectors = parse("> .子, & .plain", SelectorType::Relative);
        let result = absolutize_selector_list(&selectors, StyleNestingParent::Scope, &empty).unwrap();
        drop(selectors);
        assert_eq!(
            text(result),
            [":where(:scope) > .子", ":where(:scope) .plain"].map(utf16)
        );
        let parents = parse(":has(.親)", SelectorType::Standalone);
        let selectors = parse(":has(&)", SelectorType::Standalone);
        let result = absolutize_selector_list(&selectors, StyleNestingParent::Style, &parents).unwrap();
        drop((parents, selectors));
        assert!(result.is_empty());
    }

    fn contains_named_namespace_with_namespace_context(source: &str) -> bool {
        let units: Vec<_> = source.encode_utf16().collect();
        let values = consume_a_list_of_component_values(tokenize_for_parser(units.as_slice())).unwrap();
        let parsed = parse_selector_list_from_component_values(
            &values,
            &[TokenizerInput::Latin1(b"foo")],
            SelectorType::Standalone,
        )
        .unwrap();
        // NB: The parsed tree keeps its names live, which the list packed from it leases.
        let list = crate::css::selector::SelectorListRef::pack(&parsed.selectors);
        list.owned().any(|selector| contains_named_namespace(selector.view()))
    }

    #[test]
    fn named_namespace_inside_pseudo_element_compound_selector_is_seen() {
        assert!(contains_named_namespace_with_namespace_context("::slotted(foo|div)"));
    }

    #[test]
    fn named_namespace_inside_pseudo_class_argument_is_seen() {
        assert!(contains_named_namespace_with_namespace_context(":is(foo|div)"));
    }

    #[test]
    fn pseudo_element_compound_selector_without_namespace_is_clean() {
        assert!(!contains_named_namespace_with_namespace_context("::slotted(div.a)"));
    }
}
