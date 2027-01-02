/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! CSS selector parsing.

use smallvec::SmallVec;
use std::sync::Arc;

use super::css_tokenizer::{TokenizerInput, filter_code_points};
use super::ffi_support::ascii_lowercase;
use super::parser::component_value::{ComponentValue, component_values_source_text};
use super::parser::rows::{Cv, Name, Rows, Values};
use super::selector::{
    AnPlusBPattern, AttributeCaseType, AttributeMatchType, Combinator, Direction, NamespaceType,
    PseudoClassParameterType, PseudoClassType, PseudoElementParameterType, PseudoElementType, SelectorString,
    view_transition_type_state_name,
};
use super::selector::{NameSelector, QualifiedName, SelectorListRef, SelectorRef};
use super::selector_tree::{
    AttributeSelector, CompiledSelector, CompoundSelector, LanguageRange, PseudoClassSelector, PseudoElementSelector,
    PseudoElementValue, SelectorList, SimpleSelector, SimpleSelectorVec, TransitionNameAndClassSelector,
    TransitionNameSelector, ViewTransitionTypeSelector, search_text_match_filter,
};
use crate::css::style::AtomLease;
use crate::css::style::index::StyleAtomID;

const MAXIMUM_SELECTOR_NESTING_DEPTH: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectorType {
    Standalone,
    Relative,
}

pub use super::ffi_support::StyleNestingParent;
use super::selector_arena::{NestingTarget, RuleOrdinal};

/// The name of the part that the element behind ::details-content is of its details element.
pub const DETAILS_CONTENT_PART_NAME: &str = "-libweb-details-content";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectorParsingMode {
    Standard,
    Forgiving,
}

fn ascii_eq(value: &[u16], expected: &str) -> bool {
    value.len() == expected.len()
        && value
            .iter()
            .zip(expected.bytes())
            .all(|(&unit, byte)| ascii_lowercase(unit) == u16::from(byte.to_ascii_lowercase()))
}

fn ascii_starts_with(value: &[u16], expected: &str) -> bool {
    value.len() >= expected.len() && ascii_eq(&value[..expected.len()], expected)
}

fn lowercase(value: &[u16]) -> SelectorString {
    value
        .iter()
        .map(|&unit| ascii_lowercase(unit))
        .collect::<Vec<_>>()
        .into()
}

fn pseudo_class_selector(pseudo_class: PseudoClassType) -> PseudoClassSelector {
    PseudoClassSelector {
        pseudo_class,
        an_plus_b_pattern: AnPlusBPattern::default(),
        argument_selector_list: Box::new([]),
        languages: Box::new([]),
        direction: None,
        identifier: None,
        identifier_identity: StyleAtomID::NONE,
        levels: Box::new([]),
        view_transition_types: Box::new([]),
        is_forgiving: false,
        is_negated: false,
    }
}

fn split_on_commas(mut values: Values<'_>) -> Vec<Values<'_>> {
    let mut result = Vec::new();
    let mut is_first = true;
    while let Some(part) = values.split_at_comma(is_first) {
        is_first = false;
        result.push(part);
    }
    result
}

fn is_css_wide_keyword(value: &[u16]) -> bool {
    ["initial", "inherit", "unset", "revert", "revert-layer", "revert-rule"]
        .iter()
        .any(|keyword| ascii_eq(value, keyword))
}

fn clamp_integer(value: f64) -> i32 {
    value.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
}

/// Takes the next value of `stream`, and answers whether it is the identifier `expected`.
#[inline(never)]
fn next_is_ident(stream: &mut Values<'_>, expected: &str) -> bool {
    stream
        .next()
        .and_then(|value| value.ident())
        .is_some_and(|ident| ascii_eq(&ident, expected))
}

fn integer(value: Cv<'_>) -> Option<(i32, bool)> {
    let (value, is_integer, is_signed) = value.number()?;
    is_integer.then(|| (clamp_integer(value), is_signed))
}

fn dimension(value: Cv<'_>) -> Option<(i32, Name)> {
    let (value, is_integer, unit) = value.dimension()?;
    is_integer.then(|| (clamp_integer(value), unit))
}

fn ascii_i32_saturating(value: &[u16]) -> Option<i32> {
    let (negative, digits) = match value {
        [sign, digits @ ..] if *sign == b'-' as u16 => (true, digits),
        [sign, digits @ ..] if *sign == b'+' as u16 => (false, digits),
        _ => (false, value),
    };
    if digits.is_empty() {
        return None;
    }
    digits.iter().try_fold(0i32, |result, &unit| {
        let digit = i32::from(u8::try_from(unit).ok()?.checked_sub(b'0')?);
        if digit > 9 {
            return None;
        }
        Some(if negative {
            result.saturating_mul(10).saturating_sub(digit)
        } else {
            result.saturating_mul(10).saturating_add(digit)
        })
    })
}

fn digits(value: &[u16]) -> bool {
    !value.is_empty() && value.iter().all(|unit| (b'0' as u16..=b'9' as u16).contains(unit))
}

fn parse_an_plus_b_tail(stream: &mut Values<'_>, step_size: i32) -> AnPlusBPattern {
    let after_step = *stream;
    stream.discard_whitespace();
    if let Some((offset, true)) = stream.peek().and_then(integer) {
        stream.skip();
        return AnPlusBPattern { step_size, offset };
    }
    let sign = if stream.peek().is_some_and(|value| value.is_delim(b'+')) {
        1
    } else if stream.peek().is_some_and(|value| value.is_delim(b'-')) {
        -1
    } else {
        *stream = after_step;
        return AnPlusBPattern { step_size, offset: 0 };
    };
    stream.skip();
    stream.discard_whitespace();
    if let Some((offset, false)) = stream.peek().and_then(integer) {
        stream.skip();
        return AnPlusBPattern {
            step_size,
            offset: offset.saturating_mul(sign),
        };
    }
    *stream = after_step;
    AnPlusBPattern { step_size, offset: 0 }
}

// https://drafts.csswg.org/css-syntax-3/#anb-microsyntax
fn parse_an_plus_b(stream: &mut Values<'_>) -> Option<AnPlusBPattern> {
    let original = *stream;
    stream.discard_whitespace();
    if stream
        .peek()
        .and_then(|value| value.ident())
        .is_some_and(|ident| ascii_eq(&ident, "odd"))
    {
        stream.skip();
        return Some(AnPlusBPattern {
            step_size: 2,
            offset: 1,
        });
    }
    if stream
        .peek()
        .and_then(|value| value.ident())
        .is_some_and(|ident| ascii_eq(&ident, "even"))
    {
        stream.skip();
        return Some(AnPlusBPattern {
            step_size: 2,
            offset: 0,
        });
    }
    if let Some((offset, _)) = stream.peek().and_then(integer) {
        stream.skip();
        return Some(AnPlusBPattern { step_size: 0, offset });
    }
    if let Some((step_size, unit)) = stream.peek().and_then(dimension) {
        if ascii_eq(&unit, "n") {
            stream.skip();
            return Some(parse_an_plus_b_tail(stream, step_size));
        }
        if ascii_eq(&unit, "n-") {
            stream.skip();
            stream.discard_whitespace();
            // INTEROP: Chromium, Firefox and WebKit clamp the unsigned number token
            //          before applying the minus, so 2n- 2147483648 serializes as 2n-2147483647.
            if let Some((offset, false)) = stream.peek().and_then(integer) {
                stream.skip();
                return Some(AnPlusBPattern {
                    step_size,
                    offset: offset.saturating_neg(),
                });
            }
            *stream = original;
            return None;
        }
        if unit.len() > 2 && ascii_starts_with(&unit, "n-") && digits(&unit[2..]) {
            let offset = ascii_i32_saturating(&unit[1..])?;
            stream.skip();
            return Some(AnPlusBPattern { step_size, offset });
        }
    }
    if let Some(ident) = stream.peek().and_then(|value| value.ident()) {
        if ident.len() > 3 && ascii_starts_with(&ident, "-n-") && digits(&ident[3..]) {
            let offset = ascii_i32_saturating(&ident[2..])?;
            stream.skip();
            return Some(AnPlusBPattern { step_size: -1, offset });
        }
        if ascii_eq(&ident, "-n") {
            stream.skip();
            return Some(parse_an_plus_b_tail(stream, -1));
        }
        if ascii_eq(&ident, "-n-") {
            stream.skip();
            stream.discard_whitespace();
            if let Some((offset, false)) = stream.peek().and_then(integer) {
                stream.skip();
                return Some(AnPlusBPattern {
                    step_size: -1,
                    offset: offset.saturating_neg(),
                });
            }
            *stream = original;
            return None;
        }
    }

    if stream.peek().is_some_and(|value| value.is_delim(b'+')) {
        stream.skip();
    }
    let ident = stream.next().and_then(|value| value.ident());
    let ident = ident.as_deref();
    if ident.is_some_and(|ident| ascii_eq(ident, "n")) {
        return Some(parse_an_plus_b_tail(stream, 1));
    }
    if ident.is_some_and(|ident| ascii_eq(ident, "n-")) {
        stream.discard_whitespace();
        if let Some((offset, false)) = stream.peek().and_then(integer) {
            stream.skip();
            return Some(AnPlusBPattern {
                step_size: 1,
                offset: offset.saturating_neg(),
            });
        }
    }
    if let Some(ident) = ident
        && ident.len() > 2
        && ascii_starts_with(ident, "n-")
        && digits(&ident[2..])
    {
        let offset = ascii_i32_saturating(&ident[1..])?;
        return Some(AnPlusBPattern { step_size: 1, offset });
    }
    *stream = original;
    None
}

/// The process style atom of each name that the selectors of one parse name, with one reference to each. A sheet says
/// the same names many times, and the process atom table then sees each of them once.
#[derive(Default)]
pub(crate) struct NameCache {
    /// Where each name is in `units`, with its hash and its atom.
    atoms: hashbrown::HashTable<(u64, u32, u32, StyleAtomID)>,
    /// The units of all the names, one after the other.
    units: Vec<u16>,
    /// Keyed at random, so that a page cannot make many names fall into one bucket.
    hasher: foldhash::fast::RandomState,
    /// A reference to each atom, which keeps it live until the arena of the selectors leases it. Whoever holds the
    /// cache drops it after that.
    leases: Vec<AtomLease>,
}

impl NameCache {
    fn name(&mut self, value: &[u16]) -> StyleAtomID {
        use std::hash::BuildHasher;
        let hash = self.hasher.hash_one(value);
        let units = &self.units;
        if let Some(&(.., atom)) = self.atoms.find(hash, |&(entry_hash, start, length, _)| {
            entry_hash == hash && units[start as usize..(start + length) as usize] == *value
        }) {
            return atom;
        }
        let lease = crate::css::style::process_atoms().intern(value);
        let atom = lease.atom();
        self.leases.push(lease);
        let start = u32::try_from(self.units.len()).expect("the names of a sheet fit in 32 bits");
        self.units.extend_from_slice(value);
        self.atoms
            .insert_unique(hash, (hash, start, value.len() as u32, atom), |entry| entry.0);
        atom
    }
}

#[derive(Clone, Copy)]
struct CompoundPseudoElement {
    kind: PseudoElementType,
    is_alias: bool,
}

struct SelectorParser<'a> {
    is_ua_style_sheet: bool,
    is_content_blocker: bool,
    has_text_count: usize,
    declared_namespaces: Option<&'a [TokenizerInput<'a>]>,
    name_cache: Option<&'a std::cell::RefCell<NameCache>>,
    pseudo_class_context: Vec<PseudoClassType>,
    nesting_limit_exceeded: bool,
    compound_pseudo_element: Option<CompoundPseudoElement>,
    in_compound_selector_argument: bool,
    bare_current_allowed: bool,
    /// A reference to each name the parse interned, which keeps its atom live until the selector
    /// naming it leases it.
    names: std::cell::RefCell<Vec<AtomLease>>,
}

impl<'a> SelectorParser<'a> {
    fn new(declared_namespaces: Option<&'a [TokenizerInput<'a>]>) -> Self {
        Self {
            is_ua_style_sheet: false,
            is_content_blocker: false,
            has_text_count: 0,
            declared_namespaces,
            name_cache: None,
            pseudo_class_context: Vec::new(),
            nesting_limit_exceeded: false,
            compound_pseudo_element: None,
            in_compound_selector_argument: false,
            bare_current_allowed: false,
            names: std::cell::RefCell::default(),
        }
    }

    /// The process style atom of the name `value` spells.
    fn name(&self, value: &[u16]) -> StyleAtomID {
        if let Some(cache) = self.name_cache {
            return cache.borrow_mut().name(value);
        }
        let lease = crate::css::style::process_atoms().intern(value);
        let atom = lease.atom();
        self.names.borrow_mut().push(lease);
        atom
    }

    /// The process style atom of a name a qualified name holds, none for `*`, which names any.
    fn qualified_name_part(&self, value: &[u16]) -> StyleAtomID {
        match value == [b'*' as u16] {
            true => StyleAtomID::NONE,
            false => self.name(value),
        }
    }

    fn parse_selector_list(
        &mut self,
        values: Values<'_>,
        selector_type: SelectorType,
        parsing_mode: SelectorParsingMode,
    ) -> Result<SelectorList, ()> {
        // NB: This is the list of a pseudo-class, which a selector can nest to the depth limit. Its lists are small
        //     here, so that the stack of the parser does not hold the inline memory of a list at each depth.
        self.parse_selectors_in::<1, 1>(values, selector_type, parsing_mode)
            .map(|selectors| selectors.into_iter().collect())
    }

    /// Parses a selector list into inline memory, for a list that goes into an arena at once.
    fn parse_selectors(
        &mut self,
        values: Values<'_>,
        selector_type: SelectorType,
        parsing_mode: SelectorParsingMode,
    ) -> Result<ParsedSelectors, ()> {
        self.parse_selectors_in::<3, 4>(values, selector_type, parsing_mode)
    }

    /// Parses a selector list. `SELECTORS` selectors, and `COMPOUNDS` compound selectors of each, are in place.
    fn parse_selectors_in<const SELECTORS: usize, const COMPOUNDS: usize>(
        &mut self,
        values: Values<'_>,
        selector_type: SelectorType,
        parsing_mode: SelectorParsingMode,
    ) -> Result<SmallVec<[CompiledSelector; SELECTORS]>, ()> {
        if self.pseudo_class_context.len() > MAXIMUM_SELECTOR_NESTING_DEPTH {
            self.nesting_limit_exceeded = true;
            return Err(());
        }
        let mut selectors = SmallVec::new();
        let mut rest = values;
        let mut is_first = true;
        while let Some(selector_values) = rest.split_at_comma(is_first) {
            is_first = false;
            let has_text_count = self.has_text_count;
            let selector = self.parse_complex_selector::<COMPOUNDS>(selector_values, selector_type);
            if self.nesting_limit_exceeded {
                return Err(());
            }
            match selector {
                Ok(selector) => selectors.push(selector),
                // Dropping an invalid text selector under :not() would make the rule match more, so it drops the rule.
                Err(()) if parsing_mode == SelectorParsingMode::Forgiving && self.has_text_count == has_text_count => {
                    let source = selector_values.source_text(selector_values.source_range());
                    selectors.push(CompiledSelector::from_compounds::<1>(smallvec::smallvec![
                        CompoundSelector {
                            combinator: if selector_type == SelectorType::Standalone {
                                Combinator::None
                            } else {
                                Combinator::Descendant
                            },
                            is_implicit_universal_anchor: false,
                            simple_selectors: smallvec::smallvec![SimpleSelector::Invalid(source.into())],
                        }
                    ]));
                }
                Err(()) => return Err(()),
            }
        }
        if selectors.is_empty() && parsing_mode != SelectorParsingMode::Forgiving {
            return Err(());
        }
        Ok(selectors)
    }

    fn parse_complex_selector<const COMPOUNDS: usize>(
        &mut self,
        values: Values<'_>,
        selector_type: SelectorType,
    ) -> Result<CompiledSelector, ()> {
        let mut stream = values;
        let initial_text_count = self.has_text_count;
        let mut first_combinator = self.parse_combinator(&mut stream);
        match selector_type {
            SelectorType::Standalone => {
                if first_combinator.is_some_and(|combinator| combinator != Combinator::Descendant) {
                    return Err(());
                }
                first_combinator = Some(Combinator::None);
            }
            SelectorType::Relative if first_combinator.is_none() => {
                first_combinator = Some(Combinator::Descendant);
            }
            SelectorType::Relative => {}
        }

        let mut first = self.parse_compound_selector(&mut stream)?;
        if first.simple_selectors.is_empty() {
            return Err(());
        }
        first.combinator = first_combinator.unwrap_or(Combinator::None);
        let mut compounds = SmallVec::<[CompoundSelector; COMPOUNDS]>::new();
        compounds.push(first);

        while !stream.is_empty() {
            let Some(combinator) = self.parse_combinator(&mut stream) else {
                break;
            };
            let mut compound = self.parse_compound_selector(&mut stream)?;
            if compound.simple_selectors.is_empty() {
                if !stream.is_empty() || combinator != Combinator::Descendant {
                    return Err(());
                }
                break;
            }
            // https://drafts.csswg.org/selectors-4/#pseudo-element-structure
            // NB: A logical combination cannot use a combinator to leave these pseudo-elements.
            if self
                .compound_pseudo_element
                .is_some_and(|element| element.kind.only_allows_logical_pseudo_classes())
            {
                return Err(());
            }
            // https://drafts.csswg.org/selectors-4/#logical-combination
            // INTEROP: Chromium and Firefox require the arguments of :is(), :where() and :not() to be
            //          compound selectors inside :host() and ::slotted().
            if self.in_compound_selector_argument
                && matches!(
                    self.pseudo_class_context.last(),
                    Some(PseudoClassType::Is | PseudoClassType::Where | PseudoClassType::Not)
                )
                && !self.pseudo_class_context.contains(&PseudoClassType::HostContext)
            {
                return Err(());
            }
            compound.combinator = combinator;
            compounds.push(compound);
        }
        if !stream.is_empty() {
            return Err(());
        }

        if self.has_text_count != initial_text_count
            && selector_type == SelectorType::Relative
            && compounds.len() > 1
            && compounds[0].combinator == Combinator::Descendant
            && matches!(compounds[0].simple_selectors.as_slice(), [SimpleSelector::PseudoClass(pc)] if pc.pseudo_class == PseudoClassType::Scope)
        {
            compounds.remove(0);
        }
        self.compile_complex_selector(compounds)
    }

    /// Has the ::details-content in `compounds`, which another pseudo-element follows, select its element as a part of the
    /// details element. Rules for the pseudo-elements of a part are found and matched from the element itself.
    fn select_details_content_as_part(&self, compounds: &mut [CompoundSelector]) {
        for compound in compounds {
            if let Some(SimpleSelector::PseudoElement(pseudo_element)) = compound.simple_selectors.first_mut()
                && pseudo_element.pseudo_element == PseudoElementType::DetailsContent
            {
                let part_name: Vec<u16> = DETAILS_CONTENT_PART_NAME.encode_utf16().collect();
                let serialized_name: Vec<u16> = pseudo_element.pseudo_element.name().encode_utf16().collect();
                **pseudo_element = PseudoElementSelector {
                    pseudo_element: PseudoElementType::Part,
                    serialized_name: Some(serialized_name.into()),
                    identifier_identities: Box::new([self.name(&part_name)]),
                    value: PseudoElementValue::Identifiers(Box::new([part_name.into()])),
                };
            }
        }
    }

    /// Checks the compound selectors of a complex selector, and makes the selector of them.
    // NB: This is not part of the function that a nested selector calls again, so that its memory is not on the stack
    //     at each depth.
    #[inline(never)]
    fn compile_complex_selector<const COMPOUNDS: usize>(
        &self,
        compounds: SmallVec<[CompoundSelector; COMPOUNDS]>,
    ) -> Result<CompiledSelector, ()> {
        let mut compounds = normalize_pseudo_element_transitions(compounds);
        // NB: Only the first two pseudo-elements and their count decide whether the selector is valid.
        let mut pseudo_elements = [PseudoElementType::Part; 2];
        let mut pseudo_element_count = 0_usize;
        let mut saw_pseudo_element_transition = false;
        for compound in &compounds {
            if saw_pseudo_element_transition && compound.combinator != Combinator::PseudoElement {
                return Err(());
            }
            saw_pseudo_element_transition |= compound.combinator == Combinator::PseudoElement;
            if let Some(SimpleSelector::PseudoElement(pseudo_element)) = compound.simple_selectors.first() {
                if let Some(slot) = pseudo_elements.get_mut(pseudo_element_count) {
                    *slot = pseudo_element.pseudo_element;
                }
                pseudo_element_count += 1;
            }
        }
        // https://drafts.csswg.org/css-pseudo-4/#details-content-pseudo
        // ::details-content is an element-backed pseudo-element, which can be followed by other pseudo-elements.
        let is_pseudo_element_of_details_content = pseudo_element_count == 2
            && pseudo_elements[0] == PseudoElementType::DetailsContent
            && matches!(
                pseudo_elements[1],
                PseudoElementType::Before
                    | PseudoElementType::After
                    | PseudoElementType::Marker
                    | PseudoElementType::FirstLetter
                    | PseudoElementType::FirstLine
            );
        // https://drafts.csswg.org/css-shadow-1/#slotted-pseudo
        // The ::slotted() pseudo-element can be followed by a tree-abiding pseudo-element, like ::slotted()::marker.
        if pseudo_element_count > 1
            && !(pseudo_element_count == 2
                && pseudo_elements[0] == PseudoElementType::Part
                && pseudo_elements[1] != PseudoElementType::Part)
            && !(pseudo_element_count == 2
                && pseudo_elements[0] == PseudoElementType::Slotted
                && match pseudo_elements[1] {
                    PseudoElementType::Before
                    | PseudoElementType::After
                    | PseudoElementType::Marker
                    | PseudoElementType::DetailsContent
                    | PseudoElementType::FileSelectorButton => true,
                    // INTEROP: Chromium and Firefox reject user action pseudo-classes on a slotted placeholder.
                    PseudoElementType::Placeholder => compounds
                        .last()
                        .is_some_and(|compound| compound.simple_selectors.len() == 1),
                    _ => false,
                })
            && !is_pseudo_element_of_details_content
        {
            return Err(());
        }
        if is_pseudo_element_of_details_content {
            self.select_details_content_as_part(&mut compounds);
        }
        for compound in &compounds {
            if !matches!(compound.simple_selectors.first(), Some(SimpleSelector::PseudoElement(pseudo_element))
                if pseudo_element.pseudo_element == PseudoElementType::SearchText)
            {
                continue;
            }
            match &compound.simple_selectors[1..] {
                [] => {}
                [filter] if search_text_match_filter(filter).is_some() => {}
                _ => return Err(()),
            }
        }
        for compound in &compounds {
            let Some(SimpleSelector::PseudoElement(pseudo_element)) = compound.simple_selectors.first() else {
                continue;
            };
            // https://drafts.csswg.org/css-view-transitions-1/#pseudo-root
            // If a descendant pseudo of a pseudo-element root has no other siblings, then :only-child matches that
            // pseudo.
            // INTEROP: Selectors 4 allows logical combination and user action pseudo-classes after any
            //          pseudo-element, but browsers reject every pseudo-class other than :only-child after a view
            //          transition pseudo-element, and none at all after ::view-transition.
            let allows_only_child = match pseudo_element.pseudo_element {
                PseudoElementType::ViewTransition => false,
                PseudoElementType::ViewTransitionGroup
                | PseudoElementType::ViewTransitionImagePair
                | PseudoElementType::ViewTransitionNew
                | PseudoElementType::ViewTransitionOld => true,
                _ => continue,
            };
            let is_only_child = |simple_selector: &SimpleSelector| {
                matches!(simple_selector, SimpleSelector::PseudoClass(pseudo_class)
                    if pseudo_class.pseudo_class == PseudoClassType::OnlyChild)
            };
            if !compound.simple_selectors[1..]
                .iter()
                .all(|simple_selector| allows_only_child && is_only_child(simple_selector))
            {
                return Err(());
            }
        }
        Ok(CompiledSelector::from_compounds(compounds))
    }

    // NB: This keeps the memory for a name out of the stack of the functions that a nested selector calls again.
    #[inline(never)]
    fn parse_qualified_name(&self, stream: &mut Values<'_>, allow_wildcard: bool) -> Option<QualifiedName> {
        fn name(value: Cv<'_>) -> Option<Name> {
            if value.is_delim(b'*') {
                return Some(Name::from_slice(&[b'*' as u16]));
            }
            value.ident()
        }

        let original = *stream;
        let first = stream.next()?;
        if first.is_delim(b'|') {
            let parsed_name = stream.next().and_then(name)?;
            if !allow_wildcard && parsed_name[..] == [b'*' as u16] {
                *stream = original;
                return None;
            }
            return Some(QualifiedName::new(
                NamespaceType::None,
                StyleAtomID::NONE,
                self.qualified_name_part(&parsed_name),
            ));
        }

        let Some(first_name) = name(first) else {
            *stream = original;
            return None;
        };
        if stream.peek().is_some_and(|value| value.is_delim(b'|')) && stream.peek_n(1).and_then(name).is_some() {
            stream.skip();
            let parsed_name = name(stream.next().unwrap()).unwrap();
            if !allow_wildcard && parsed_name[..] == [b'*' as u16] {
                *stream = original;
                return None;
            }
            let namespace_type = if first_name[..] == [b'*' as u16] {
                NamespaceType::Any
            } else {
                NamespaceType::Named
            };
            if namespace_type == NamespaceType::Named
                && self.declared_namespaces.is_some_and(|declared_namespaces| {
                    !declared_namespaces.iter().any(|namespace| {
                        namespace.len() == first_name.len()
                            && first_name
                                .iter()
                                .enumerate()
                                .all(|(index, code_unit)| namespace.code_unit_at(index) == *code_unit)
                    })
                })
            {
                *stream = original;
                return None;
            }
            return Some(QualifiedName::new(
                namespace_type,
                if namespace_type == NamespaceType::Named {
                    self.name(&first_name)
                } else {
                    StyleAtomID::NONE
                },
                self.qualified_name_part(&parsed_name),
            ));
        }
        if !allow_wildcard && first_name[..] == [b'*' as u16] {
            *stream = original;
            return None;
        }
        Some(QualifiedName::new(
            NamespaceType::Default,
            StyleAtomID::NONE,
            self.qualified_name_part(&first_name),
        ))
    }

    #[inline(never)]
    fn next_is_pseudo_element(&self, stream: &Values<'_>) -> bool {
        if !stream.peek().is_some_and(|value| value.is_colon()) {
            return false;
        }
        if stream.peek_n(1).is_some_and(|value| value.is_colon()) {
            return true;
        }
        let Some(name) = stream.peek_n(1).and_then(|value| value.ident()) else {
            return false;
        };
        PseudoElementType::from_name(&name).is_some_and(|(pseudo_element, _)| {
            matches!(
                pseudo_element,
                PseudoElementType::After
                    | PseudoElementType::Before
                    | PseudoElementType::FirstLetter
                    | PseudoElementType::FirstLine
            )
        })
    }

    fn parse_simple_selector(&mut self, stream: &mut Values<'_>) -> Result<Option<SimpleSelector>, ()> {
        if stream
            .peek()
            .is_none_or(|value| value.is_whitespace() || value.is_comma())
        {
            return Ok(None);
        }

        let original = *stream;
        if let Some(qualified_name) = self.parse_qualified_name(stream, true) {
            return Ok(Some(if qualified_name.name.is_none() {
                SimpleSelector::Universal(Box::new(qualified_name))
            } else {
                SimpleSelector::TagName(Box::new(qualified_name))
            }));
        }
        *stream = original;

        if self.next_is_pseudo_element(stream) {
            return self.parse_pseudo_element(stream).map(Some);
        }
        if stream.peek().is_some_and(|value| value.is_colon()) {
            return self.parse_pseudo_class(stream).map(Some);
        }
        if stream.peek().is_some_and(|value| {
            value.is_delim(b'>') || value.is_delim(b'+') || value.is_delim(b'~') || value.is_delim(b'|')
        }) {
            return Ok(None);
        }

        let first = stream.next().ok_or(())?;
        if first.is_delim(b'&') {
            return Ok(Some(SimpleSelector::Nesting));
        }
        if first.is_delim(b'.') {
            return self.parse_class(stream.next()).map(Some);
        }
        if let Some(id) = self.parse_id(first) {
            return Ok(Some(id));
        }
        if let Some(values) = first.square_block() {
            return self.parse_attribute(values).map(Some);
        }
        Err(())
    }

    #[inline(never)]
    fn parse_class(&self, name: Option<Cv<'_>>) -> Result<SimpleSelector, ()> {
        let class_name = name.and_then(|value| value.ident()).ok_or(())?;
        Ok(SimpleSelector::Class(NameSelector::new(self.name(&class_name))))
    }

    #[inline(never)]
    fn parse_id(&self, value: Cv<'_>) -> Option<SimpleSelector> {
        let id = value.id()?;
        Some(SimpleSelector::Id(NameSelector::new(self.name(&id))))
    }

    /// The pseudo-class that `value` names, and the contents of `value` if it is a function.
    #[inline(never)]
    fn pseudo_class_named(value: Cv<'_>) -> Result<(PseudoClassType, Option<Values<'_>>), ()> {
        if let Some(name) = value.ident() {
            return Ok((PseudoClassType::from_name(&name).ok_or(())?, None));
        }
        let (name, function_values) = value.function().ok_or(())?;
        Ok((PseudoClassType::from_name(&name).ok_or(())?, Some(function_values)))
    }

    #[inline(never)]
    fn parse_attribute(&self, values: Values<'_>) -> Result<SimpleSelector, ()> {
        let mut stream = values;
        stream.discard_whitespace();
        let qualified_name = self.parse_qualified_name(&mut stream, false).ok_or(())?;
        stream.discard_whitespace();
        if stream.is_empty() {
            return Ok(SimpleSelector::Attribute(Box::new(AttributeSelector {
                match_type: AttributeMatchType::HasAttribute,
                qualified_name,
                value: SelectorString::default(),
                value_identity: StyleAtomID::NONE,
                case_type: AttributeCaseType::Default,
            })));
        }

        let first = stream.next().ok_or(())?;
        let match_type = if first.is_delim(b'=') {
            AttributeMatchType::ExactValue
        } else {
            let second = stream.next().ok_or(())?;
            if !second.is_delim(b'=') {
                return Err(());
            }
            if first.is_delim(b'~') {
                AttributeMatchType::ContainsWord
            } else if first.is_delim(b'*') {
                AttributeMatchType::ContainsString
            } else if first.is_delim(b'|') {
                AttributeMatchType::StartsWithSegment
            } else if first.is_delim(b'^') {
                AttributeMatchType::StartsWithString
            } else if first.is_delim(b'$') {
                AttributeMatchType::EndsWithString
            } else {
                return Err(());
            }
        };
        stream.discard_whitespace();
        let value: SelectorString = stream
            .next()
            .and_then(|value| value.ident().or_else(|| value.string()))
            .ok_or(())?
            .as_slice()
            .into();
        stream.discard_whitespace();
        let case_type = match stream.next() {
            None => AttributeCaseType::Default,
            Some(value) if value.ident().is_some_and(|ident| ascii_eq(&ident, "i")) => AttributeCaseType::Insensitive,
            Some(value) if value.ident().is_some_and(|ident| ascii_eq(&ident, "s")) => AttributeCaseType::Sensitive,
            Some(_) => return Err(()),
        };
        stream.discard_whitespace();
        if !stream.is_empty() {
            return Err(());
        }
        Ok(SimpleSelector::Attribute(Box::new(AttributeSelector {
            match_type,
            qualified_name,
            value_identity: self.name(value.units()),
            value,
            case_type,
        })))
    }

    fn follows_search_text(&self) -> bool {
        self.compound_pseudo_element
            .is_some_and(|element| element.kind == PseudoElementType::SearchText)
    }

    fn parse_pseudo_class(&mut self, stream: &mut Values<'_>) -> Result<SimpleSelector, ()> {
        if !stream.next().is_some_and(|value| value.is_colon()) {
            return Err(());
        }
        let (pseudo_class, function_values) = Self::pseudo_class_named(stream.next().ok_or(())?)?;
        if matches!(
            pseudo_class,
            PseudoClassType::LibwebHtmlDocument | PseudoClassType::LibwebListBox
        ) && !self.is_ua_style_sheet
        {
            return Err(());
        }
        let Some(function_values) = function_values else {
            if !pseudo_class.metadata().is_valid_as_identifier {
                return Err(());
            }
            if pseudo_class == PseudoClassType::Current && !self.follows_search_text() && !self.bare_current_allowed {
                return Err(());
            }
            return Ok(SimpleSelector::PseudoClass(Box::new(pseudo_class_selector(
                pseudo_class,
            ))));
        };
        let metadata = pseudo_class.metadata();
        if !metadata.is_valid_as_function {
            return Err(());
        }
        if pseudo_class == PseudoClassType::HasText {
            if !self.is_content_blocker {
                return Err(());
            }
            self.has_text_count += 1;
            // A search can run out of steps, and a count of matching siblings has no safe answer for that.
            if self
                .pseudo_class_context
                .iter()
                .any(|outer| matches!(outer, PseudoClassType::NthChild | PseudoClassType::NthLastChild))
            {
                return Err(());
            }
        }
        if function_values.is_empty() && metadata.parameter_type != PseudoClassParameterType::ForgivingSelectorList {
            return Err(());
        }
        if pseudo_class == PseudoClassType::Has && self.pseudo_class_context.contains(&PseudoClassType::Has) {
            return Err(());
        }
        if self.pseudo_class_context.len() >= MAXIMUM_SELECTOR_NESTING_DEPTH {
            self.nesting_limit_exceeded = true;
            return Err(());
        }

        let bare_current_allowed = self.bare_current_allowed;
        self.bare_current_allowed = pseudo_class == PseudoClassType::Not && self.follows_search_text();
        self.pseudo_class_context.push(pseudo_class);
        let result = self.parse_pseudo_class_function(pseudo_class, metadata.parameter_type, function_values);
        self.pseudo_class_context.pop();
        self.bare_current_allowed = bare_current_allowed;
        result.map(SimpleSelector::PseudoClass)
    }

    fn parse_pseudo_class_function(
        &mut self,
        pseudo_class: PseudoClassType,
        parameter_type: PseudoClassParameterType,
        values: Values<'_>,
    ) -> Result<Box<PseudoClassSelector>, ()> {
        if self.pseudo_class_context.len() > MAXIMUM_SELECTOR_NESTING_DEPTH {
            self.nesting_limit_exceeded = true;
            return Err(());
        }
        let mut selector = Box::new(pseudo_class_selector(pseudo_class));
        match parameter_type {
            PseudoClassParameterType::AnPlusB | PseudoClassParameterType::AnPlusBOf => {
                let mut stream = values;
                selector.an_plus_b_pattern = parse_an_plus_b(&mut stream).ok_or(())?;
                stream.discard_whitespace();
                if stream.is_empty() {
                    return Ok(selector);
                }
                if parameter_type != PseudoClassParameterType::AnPlusBOf || !next_is_ident(&mut stream, "of") {
                    return Err(());
                }
                stream.discard_whitespace();
                selector.argument_selector_list =
                    self.parse_selector_list(stream, SelectorType::Standalone, SelectorParsingMode::Standard)?;
            }
            PseudoClassParameterType::CompoundSelector => {
                selector.argument_selector_list = Box::new([self.parse_compound_selector_argument(values)?]);
            }
            PseudoClassParameterType::ForgivingSelectorList => {
                selector.argument_selector_list =
                    self.parse_selector_list(values, SelectorType::Standalone, SelectorParsingMode::Forgiving)?;
                selector.is_forgiving = true;
            }
            PseudoClassParameterType::String
            | PseudoClassParameterType::Ident
            | PseudoClassParameterType::LanguageRanges
            | PseudoClassParameterType::LevelList
            | PseudoClassParameterType::ViewTransitionTypeList => {
                self.parse_pseudo_class_arguments(&mut selector, parameter_type, values)?;
            }
            PseudoClassParameterType::SelectorList | PseudoClassParameterType::RelativeSelectorList => {
                let selector_type = if parameter_type == PseudoClassParameterType::SelectorList {
                    SelectorType::Standalone
                } else {
                    SelectorType::Relative
                };
                selector.argument_selector_list =
                    self.parse_selector_list(values, selector_type, SelectorParsingMode::Standard)?;
                if parameter_type == PseudoClassParameterType::SelectorList
                    && selector
                        .argument_selector_list
                        .iter()
                        .any(CompiledSelector::contains_pseudo_element)
                {
                    return Err(());
                }
            }
            PseudoClassParameterType::None => return Err(()),
        }
        Ok(selector)
    }

    /// Parses the arguments of a pseudo-class that are not selectors.
    #[inline(never)]
    fn parse_pseudo_class_arguments(
        &self,
        selector: &mut PseudoClassSelector,
        parameter_type: PseudoClassParameterType,
        values: Values<'_>,
    ) -> Result<(), ()> {
        match parameter_type {
            PseudoClassParameterType::String => {
                let mut stream = values;
                stream.discard_whitespace();
                let text = stream.next().and_then(|value| value.string()).ok_or(())?;
                stream.discard_whitespace();
                if !stream.is_empty() || text.is_empty() {
                    return Err(());
                }
                selector.identifier_identity = self.name(&text);
                selector.identifier = Some(text.as_slice().into());
                let negations = self
                    .pseudo_class_context
                    .iter()
                    .filter(|&&outer| outer == PseudoClassType::Not);
                selector.is_negated = negations.count() % 2 == 1;
            }
            PseudoClassParameterType::Ident => {
                let mut stream = values;
                stream.discard_whitespace();
                let ident = stream.next().and_then(|value| value.ident()).ok_or(())?;
                stream.discard_whitespace();
                if !stream.is_empty() {
                    return Err(());
                }
                selector.direction = Some(if ascii_eq(&ident, "ltr") {
                    Direction::LeftToRight
                } else if ascii_eq(&ident, "rtl") {
                    Direction::RightToLeft
                } else {
                    Direction::Other
                });
                selector.identifier_identity = self.name(&ident);
                selector.identifier = Some(ident.as_slice().into());
            }
            PseudoClassParameterType::LanguageRanges => {
                let mut languages = Vec::new();
                for values in split_on_commas(values) {
                    let mut stream = values;
                    stream.discard_whitespace();
                    let value = stream.next().ok_or(())?;
                    let (value, is_string) = if let Some(ident) = value.ident() {
                        (SelectorString::from_utf16(&ident), false)
                    } else if let Some(string) = value.string() {
                        (SelectorString::from_utf16(&string), true)
                    } else {
                        return Err(());
                    };
                    stream.discard_whitespace();
                    if !stream.is_empty() {
                        return Err(());
                    }
                    languages.push(LanguageRange { value, is_string });
                }
                selector.languages = languages.into_boxed_slice();
            }
            PseudoClassParameterType::LevelList => {
                let mut levels = Vec::new();
                for values in split_on_commas(values) {
                    let mut stream = values;
                    stream.discard_whitespace();
                    let Some((value, true, _)) = stream.next().and_then(|value| value.number()) else {
                        return Err(());
                    };
                    if !value.is_finite() || value.fract() != 0.0 || value < i64::MIN as f64 || value > i64::MAX as f64
                    {
                        return Err(());
                    }
                    stream.discard_whitespace();
                    if !stream.is_empty() {
                        return Err(());
                    }
                    levels.push(value as i64);
                }
                selector.levels = levels.into_boxed_slice();
            }
            // https://drafts.csswg.org/css-view-transitions-2/#the-active-view-transition-type-pseudo
            // :active-view-transition-type( <custom-ident># )
            // NB: `none` and a name starting with "-ua-" are no <view-transition-type>s, so they match nothing.
            PseudoClassParameterType::ViewTransitionTypeList => {
                let mut types = Vec::new();
                for values in split_on_commas(values) {
                    let mut stream = values;
                    stream.discard_whitespace();
                    let ident = stream.next().and_then(|value| value.ident()).ok_or(())?;
                    stream.discard_whitespace();
                    if !stream.is_empty() || is_css_wide_keyword(&ident) || ascii_eq(&ident, "default") {
                        return Err(());
                    }
                    types.push(ViewTransitionTypeSelector {
                        name: SelectorString::from_utf16(&ident),
                        state: self.name(&view_transition_type_state_name(&ident)),
                    });
                }
                selector.view_transition_types = types.into_boxed_slice();
            }
            _ => unreachable!("the pseudo-class takes selectors or nothing"),
        }
        Ok(())
    }

    #[inline(never)]
    fn parse_pseudo_element(&mut self, stream: &mut Values<'_>) -> Result<SimpleSelector, ()> {
        // https://drafts.csswg.org/selectors-4/#logical-combination
        // Pseudo-elements are not valid within :is(), :where(), :not() or :has(). In the forgiving lists of :is() and
        // :where() that makes the selector an invalid item, which matches nothing and adds no specificity.
        if self.in_compound_selector_argument
            || matches!(
                self.pseudo_class_context.last(),
                Some(PseudoClassType::Is | PseudoClassType::Where | PseudoClassType::Not | PseudoClassType::Has)
            )
        {
            return Err(());
        }
        if !stream.next().is_some_and(|value| value.is_colon()) {
            return Err(());
        }
        let double_colon = stream.peek().is_some_and(|value| value.is_colon());
        if double_colon {
            stream.skip();
        }
        let name_value = stream.next().ok_or(())?;
        let (name, function_values) = if let Some(name) = name_value.ident() {
            (name, None)
        } else if let Some((name, values)) = name_value.function() {
            (name, Some(values))
        } else {
            return Err(());
        };

        let Some((pseudo_element, alias)) = PseudoElementType::from_name(&name) else {
            if function_values.is_none() && ascii_starts_with(&name, "-webkit-") && !self.inside_has() {
                return Ok(SimpleSelector::PseudoElement(Box::new(PseudoElementSelector {
                    pseudo_element: PseudoElementType::UnknownWebKit,
                    serialized_name: Some(lowercase(&name)),
                    value: PseudoElementValue::None,
                    identifier_identities: Box::new([]),
                })));
            }
            return Err(());
        };
        if self.inside_has() {
            return Err(());
        }
        if !double_colon {
            if function_values.is_some()
                || !matches!(
                    pseudo_element,
                    PseudoElementType::After
                        | PseudoElementType::Before
                        | PseudoElementType::FirstLetter
                        | PseudoElementType::FirstLine
                )
            {
                return Err(());
            }
            return Ok(SimpleSelector::PseudoElement(Box::new(PseudoElementSelector {
                pseudo_element,
                serialized_name: alias.map(|alias| alias.encode_utf16().collect::<Vec<_>>().into()),
                value: PseudoElementValue::None,
                identifier_identities: Box::new([]),
            })));
        }

        let metadata = pseudo_element.metadata();
        let value = match function_values {
            Some(_) if !metadata.is_valid_as_function => return Err(()),
            None if !metadata.is_valid_as_identifier => return Err(()),
            None => PseudoElementValue::None,
            Some(values) => self.parse_pseudo_element_function(metadata.parameter_type, values)?,
        };
        Ok(SimpleSelector::PseudoElement(Box::new(PseudoElementSelector {
            pseudo_element,
            serialized_name: alias.map(|alias| alias.encode_utf16().collect::<Vec<_>>().into()),
            identifier_identities: match &value {
                PseudoElementValue::Identifiers(identifiers) => identifiers
                    .iter()
                    .map(|identifier| self.name(identifier.units()))
                    .collect(),
                PseudoElementValue::TransitionName(argument) => {
                    let name = match &argument.name {
                        TransitionNameSelector::Name(name) => Some(name),
                        TransitionNameSelector::Universal => None,
                    };
                    name.into_iter()
                        .chain(&argument.classes)
                        .map(|identifier| self.name(identifier.units()))
                        .collect()
                }
                _ => Box::new([]),
            },
            value,
        })))
    }

    fn inside_has(&self) -> bool {
        self.pseudo_class_context.contains(&PseudoClassType::Has)
    }

    fn parse_pseudo_element_function(
        &mut self,
        parameter_type: PseudoElementParameterType,
        values: Values<'_>,
    ) -> Result<PseudoElementValue, ()> {
        let mut stream = values;
        stream.discard_whitespace();
        match parameter_type {
            PseudoElementParameterType::None => {
                if !stream.is_empty() {
                    return Err(());
                }
                Ok(PseudoElementValue::None)
            }
            PseudoElementParameterType::CompoundSelector => Ok(PseudoElementValue::CompoundSelector(Arc::new(
                self.parse_compound_selector_argument(stream)?,
            ))),
            // https://drafts.csswg.org/css-pseudo-4/#typedef-highlight-name-selector
            // <highlight-name-selector> = '*' | <custom-ident>
            PseudoElementParameterType::HighlightNameSelector => {
                let argument = stream.next().ok_or(())?;
                let value = if argument.is_delim(b'*') {
                    PseudoElementValue::Universal
                } else {
                    // INTEROP: All major browsers accept any identifier here, including CSS-wide keywords and default.
                    let name = argument.ident().ok_or(())?;
                    PseudoElementValue::Identifiers(Box::new([name.as_slice().into()]))
                };
                stream.discard_whitespace();
                if !stream.is_empty() {
                    return Err(());
                }
                Ok(value)
            }
            PseudoElementParameterType::IdentList => {
                let mut identifiers = Vec::new();
                while !stream.is_empty() {
                    identifiers.push(
                        stream
                            .next()
                            .and_then(|value| value.ident())
                            .ok_or(())?
                            .as_slice()
                            .into(),
                    );
                    stream.discard_whitespace();
                }
                if identifiers.is_empty() {
                    return Err(());
                }
                Ok(PseudoElementValue::Identifiers(identifiers.into_boxed_slice()))
            }
            // https://drafts.csswg.org/css-view-transitions-2/#typedef-pt-name-and-class-selector
            // <pt-name-and-class-selector> = <pt-name-selector> <pt-class-selector>? | <pt-class-selector>
            // <pt-class-selector> = ['.' <custom-ident>]+
            // When interpreting the above grammar, white space is forbidden:
            // * Between <pt-name-selector> and <pt-class-selector>
            // * Between any of the components of <pt-class-selector>.
            PseudoElementParameterType::PTNameAndClassSelector => {
                fn custom_ident(value: Option<Cv<'_>>) -> Result<SelectorString, ()> {
                    let ident = value.and_then(|value| value.ident()).ok_or(())?;
                    if is_css_wide_keyword(&ident) || ascii_eq(&ident, "default") {
                        return Err(());
                    }
                    Ok(ident.as_slice().into())
                }

                // https://drafts.csswg.org/css-view-transitions-1/#typedef-pt-name-selector
                // <pt-name-selector> = '*' | <custom-ident>
                // INTEROP: When only classes are given, browsers serialize an explicit universal name.
                let name = if stream.peek().is_some_and(|value| value.is_delim(b'*')) {
                    stream.skip();
                    TransitionNameSelector::Universal
                } else if stream.peek().is_some_and(|value| value.is_delim(b'.')) {
                    TransitionNameSelector::Universal
                } else {
                    TransitionNameSelector::Name(custom_ident(stream.next())?)
                };

                let mut classes = Vec::new();
                while stream.peek().is_some_and(|value| value.is_delim(b'.')) {
                    stream.skip();
                    classes.push(custom_ident(stream.next())?);
                }
                stream.discard_whitespace();
                if !stream.is_empty() {
                    return Err(());
                }
                Ok(PseudoElementValue::TransitionName(Box::new(
                    TransitionNameAndClassSelector {
                        name,
                        classes: classes.into_boxed_slice(),
                    },
                )))
            }
        }
    }

    // https://drafts.csswg.org/selectors-4/#pseudo-element-states
    fn allows_selector_after_pseudo_element(pseudo_element: CompoundPseudoElement, selector: &SimpleSelector) -> bool {
        let pseudo_class = match selector {
            SimpleSelector::PseudoClass(selector) => Some(selector.pseudo_class),
            _ => None,
        };
        if matches!(
            pseudo_class,
            Some(PseudoClassType::Is | PseudoClassType::Where | PseudoClassType::Not)
        ) {
            return true;
        }

        match pseudo_element.kind {
            kind if kind.only_allows_logical_pseudo_classes() => false,
            // INTEROP: Only user action pseudo-classes can directly follow these form control pseudo-elements.
            PseudoElementType::FileSelectorButton
            | PseudoElementType::Placeholder
            | PseudoElementType::SliderThumb
            | PseudoElementType::SliderTrack
            | PseudoElementType::SliderFill
            | PseudoElementType::ColorSwatch
            | PseudoElementType::WebkitColorSwatchWrapper
            | PseudoElementType::WebkitInnerSpinButton
            | PseudoElementType::WebkitMeterInnerElement
            | PseudoElementType::WebkitSearchCancelButton => match pseudo_class {
                Some(PseudoClassType::Hover | PseudoClassType::Active | PseudoClassType::Focus) => true,
                Some(PseudoClassType::FocusVisible | PseudoClassType::FocusWithin) => {
                    // INTEROP: Chromium and WebKit allow both states after ::-webkit-input-placeholder.
                    pseudo_element.kind != PseudoElementType::Placeholder || pseudo_element.is_alias
                }
                _ => false,
            },
            // https://drafts.csswg.org/css-pseudo-4/#element-like
            // INTEROP: Reject selectors that depend on the position of the element in the shadow tree.
            // NB: Ladybird supports testing a part's children with :empty and :has().
            PseudoElementType::DetailsContent
                if matches!(pseudo_class, Some(PseudoClassType::Empty | PseudoClassType::Has)) =>
            {
                false
            }
            PseudoElementType::DetailsContent | PseudoElementType::Part => !matches!(
                pseudo_class,
                None | Some(
                    PseudoClassType::Root
                        | PseudoClassType::FirstChild
                        | PseudoClassType::FirstOfType
                        | PseudoClassType::LastChild
                        | PseudoClassType::LastOfType
                        | PseudoClassType::OnlyChild
                        | PseudoClassType::OnlyOfType
                        | PseudoClassType::NthChild
                        | PseudoClassType::NthLastChild
                        | PseudoClassType::NthLastOfType
                        | PseudoClassType::NthOfType
                        | PseudoClassType::Scope
                        | PseudoClassType::Host
                        | PseudoClassType::HostContext
                )
            ),
            _ => true,
        }
    }

    // https://drafts.csswg.org/selectors-4/#typedef-compound-selector
    // <compound-selector> = [ <type-selector>? <subclass-selector>* ]!
    fn parse_compound_selector_argument(&mut self, mut stream: Values<'_>) -> Result<CompiledSelector, ()> {
        stream.discard_whitespace();
        let was_in_compound_selector_argument = std::mem::replace(&mut self.in_compound_selector_argument, true);
        let compound = self.parse_compound_selector(&mut stream);
        self.in_compound_selector_argument = was_in_compound_selector_argument;
        let compound = compound?;
        stream.discard_whitespace();
        if !stream.is_empty() || compound.simple_selectors.is_empty() {
            return Err(());
        }
        Ok(CompiledSelector::new(Box::new([compound])))
    }

    fn parse_compound_selector(&mut self, stream: &mut Values<'_>) -> Result<CompoundSelector, ()> {
        let outer_pseudo_element = self.compound_pseudo_element;
        // Note: The logical combination pseudo-classes pass any restrictions on validity of selectors at their
        //       position to their arguments.
        let inherit_restrictions = match self.pseudo_class_context.last() {
            Some(PseudoClassType::Not) => true,
            // NB: Ladybird allows forgiving selector lists on ::part() to match the exposed element itself.
            Some(PseudoClassType::Is | PseudoClassType::Where) => {
                outer_pseudo_element.is_none_or(|element| element.kind != PseudoElementType::Part)
            }
            _ => false,
        };
        if !inherit_restrictions {
            self.compound_pseudo_element = None;
        }
        let simple_selectors = self.parse_compound_simple_selectors(stream);
        self.compound_pseudo_element = outer_pseudo_element;
        Ok(CompoundSelector {
            combinator: Combinator::None,
            is_implicit_universal_anchor: false,
            simple_selectors: simple_selectors?,
        })
    }

    fn parse_compound_simple_selectors(
        &mut self,
        stream: &mut Values<'_>,
    ) -> Result<SmallVec<[SimpleSelector; 4]>, ()> {
        let mut simple_selectors = SmallVec::new();
        while let Some(simple_selector) = self.parse_simple_selector(stream)? {
            if matches!(
                simple_selector,
                SimpleSelector::TagName(_) | SimpleSelector::Universal(_)
            ) && !simple_selectors.is_empty()
            {
                return Err(());
            }
            if let SimpleSelector::PseudoElement(pseudo_element) = &simple_selector {
                self.compound_pseudo_element = Some(CompoundPseudoElement {
                    kind: pseudo_element.pseudo_element,
                    is_alias: pseudo_element.serialized_name.is_some()
                        && pseudo_element.pseudo_element != PseudoElementType::UnknownWebKit,
                });
            } else if let Some(pseudo_element) = self.compound_pseudo_element
                && !Self::allows_selector_after_pseudo_element(pseudo_element, &simple_selector)
            {
                return Err(());
            }
            simple_selectors.push(simple_selector);
        }
        Ok(simple_selectors)
    }

    fn parse_combinator(&self, stream: &mut Values<'_>) -> Option<Combinator> {
        let original = *stream;
        let had_whitespace = stream.peek().is_some_and(|value| value.is_whitespace());
        stream.discard_whitespace();
        let combinator = if stream.peek().is_some_and(|value| value.is_delim(b'>')) {
            stream.skip();
            Some(Combinator::ImmediateChild)
        } else if stream.peek().is_some_and(|value| value.is_delim(b'+')) {
            stream.skip();
            Some(Combinator::NextSibling)
        } else if stream.peek().is_some_and(|value| value.is_delim(b'~')) {
            stream.skip();
            Some(Combinator::SubsequentSibling)
        } else if stream.peek().is_some_and(|value| value.is_delim(b'|'))
            && stream.peek_n(1).is_some_and(|value| value.is_delim(b'|'))
        {
            stream.skip();
            stream.skip();
            Some(Combinator::Column)
        } else if had_whitespace {
            Some(Combinator::Descendant)
        } else {
            *stream = original;
            None
        };
        if combinator.is_some() {
            stream.discard_whitespace();
        }
        combinator
    }
}

pub(super) fn meter_value_state(alias: &[u16]) -> Option<PseudoClassType> {
    if ascii_eq(alias, "-webkit-meter-optimum-value") {
        Some(PseudoClassType::OptimalValue)
    } else if ascii_eq(alias, "-webkit-meter-suboptimum-value") {
        Some(PseudoClassType::SuboptimalValue)
    } else if ascii_eq(alias, "-webkit-meter-even-less-good-value") {
        Some(PseudoClassType::EvenLessGoodValue)
    } else {
        None
    }
}

fn normalize_pseudo_element_transitions<const COMPOUNDS: usize>(
    compounds: SmallVec<[CompoundSelector; COMPOUNDS]>,
) -> SmallVec<[CompoundSelector; COMPOUNDS]> {
    if !compounds.iter().any(|compound| {
        compound
            .simple_selectors
            .iter()
            .any(|simple| matches!(simple, SimpleSelector::PseudoElement(_)))
    }) {
        return compounds;
    }

    let mut normalized = SmallVec::new();
    for compound in compounds {
        let mut combinator = compound.combinator;
        let mut current = SimpleSelectorVec::new();
        for simple in compound.simple_selectors {
            if let SimpleSelector::PseudoElement(element) = &simple {
                if element.pseudo_element == PseudoElementType::SliderFill
                    && let Some(state) = element.serialized_name.as_deref().and_then(meter_value_state)
                {
                    current.push(super::selector_operations::where_pseudo_class(state));
                }
                if current.is_empty() {
                    normalized.push(CompoundSelector {
                        combinator,
                        is_implicit_universal_anchor: true,
                        simple_selectors: smallvec::smallvec![SimpleSelector::Universal(Box::new(QualifiedName::new(
                            NamespaceType::Any,
                            StyleAtomID::NONE,
                            StyleAtomID::NONE,
                        )))],
                    });
                } else {
                    normalized.push(CompoundSelector {
                        combinator,
                        is_implicit_universal_anchor: false,
                        simple_selectors: std::mem::take(&mut current),
                    });
                }
                combinator = Combinator::PseudoElement;
            }
            current.push(simple);
        }
        if !current.is_empty() {
            normalized.push(CompoundSelector {
                combinator,
                is_implicit_universal_anchor: false,
                simple_selectors: current,
            });
        }
    }
    normalized
}

#[expect(
    clippy::result_unit_err,
    reason = "selector parsing distinguishes only success and failure"
)]
pub fn parse_selector_list<'a>(
    input: impl Into<TokenizerInput<'a>>,
    declared_namespaces: &[TokenizerInput<'_>],
    selector_type: SelectorType,
    parsing_mode: SelectorParsingMode,
) -> Result<ParsedSelectorTree, ()> {
    let filtered = filter_code_points(input.into());
    let input = filtered.as_input();
    let mut rows = Rows::default();
    rows.fill_from(input)?;
    parse_selector_list_with_mode(
        rows.values(input, false),
        None,
        declared_namespaces,
        selector_type,
        parsing_mode,
        false,
        false,
    )
}

fn parse_selector_list_with_mode(
    values: Values<'_>,
    name_cache: Option<&std::cell::RefCell<NameCache>>,
    declared_namespaces: &[TokenizerInput<'_>],
    selector_type: SelectorType,
    parsing_mode: SelectorParsingMode,
    is_ua_style_sheet: bool,
    is_content_blocker: bool,
) -> Result<ParsedSelectorTree, ()> {
    let mut parser = SelectorParser::new(Some(declared_namespaces));
    parser.is_ua_style_sheet = is_ua_style_sheet;
    parser.is_content_blocker = is_content_blocker;
    parser.name_cache = name_cache;
    let selectors = parser.parse_selectors(values, selector_type, parsing_mode)?;
    if parser.has_text_count != 0 && selectors.len() != 1 {
        return Err(());
    }
    Ok(ParsedSelectorTree {
        selectors,
        _names: parser.names.into_inner(),
    })
}

/// Parses the selector list that `values` are. The parser reads their source text.
pub(crate) fn parse_selector_list_from_component_values(
    values: &[ComponentValue],
    declared_namespaces: &[TokenizerInput<'_>],
    selector_type: SelectorType,
) -> Result<ParsedSelectorTree, ()> {
    let source = component_values_source_text(values);
    parse_selector_list(
        TokenizerInput::Utf16(&source),
        declared_namespaces,
        selector_type,
        SelectorParsingMode::Standard,
    )
}

/// Parses the selector list whose tokens are `rows`, which is the prelude of a qualified rule in `source`, which is
/// preprocessed text. `names` holds the names of the selectors until their arena leases them.
pub(crate) fn parse_selector_list_of_rows(
    rows: &Rows,
    names: &std::cell::RefCell<NameCache>,
    source: TokenizerInput<'_>,
    declared_namespaces: &[TokenizerInput<'_>],
    selector_type: SelectorType,
    is_ua_style_sheet: bool,
    is_content_blocker: bool,
) -> Result<ParsedSelectorTree, ()> {
    // NB: The whitespace before a rule is not part of its prelude.
    parse_selector_list_with_mode(
        rows.values(source, true),
        Some(names),
        declared_namespaces,
        selector_type,
        SelectorParsingMode::Standard,
        is_ua_style_sheet,
        is_content_blocker,
    )
}

/// The selectors of a list that the parser built, in place where they are few.
pub(crate) type ParsedSelectors = SmallVec<[CompiledSelector; 3]>;

/// A selector list as the parser built it, with the names it interned, before it is packed into
/// the arena a parsed list keeps.
pub struct ParsedSelectorTree {
    pub selectors: ParsedSelectors,
    /// A reference to each name the tree names, until the arena leases them.
    _names: Vec<AtomLease>,
}

impl ParsedSelectorTree {
    pub(crate) fn adapt_for_nesting(mut self, parent: StyleNestingParent) -> Self {
        if parent == StyleNestingParent::None {
            return self;
        }
        for selector in &mut self.selectors {
            let first = selector
                .compound_selectors()
                .first()
                .map_or(Combinator::None, |compound| compound.combinator);
            let insert_nesting = parent == StyleNestingParent::Style
                && (!matches!(first, Combinator::None | Combinator::Descendant)
                    || !super::selector_operations::contains_nesting(selector));
            if insert_nesting {
                *selector = super::selector_operations::relative_to(selector, SimpleSelector::Nesting);
            } else if first == Combinator::Descendant {
                let mut compounds = selector.to_compounds();
                compounds[0].combinator = Combinator::None;
                *selector = CompiledSelector::from_compounds::<4>(compounds.into_vec().into());
            }
        }
        self
    }

    pub(crate) fn contains_pseudo_element(&self) -> bool {
        self.selectors.iter().any(CompiledSelector::contains_pseudo_element)
    }

    pub fn is_empty(&self) -> bool {
        self.selectors.is_empty()
    }

    /// The list, packed into an arena of its own, for a rule nested in `nesting_parent`. A `&`
    /// naming a style rule is bound to it as the rule is placed.
    pub fn into_list(self, nesting_parent: StyleNestingParent) -> RustParsedSelectorList {
        self.into_list_declaring(nesting_parent, super::selector_arena::NamespaceDeclarations::default())
    }

    /// As [`Self::into_list`], for the selectors of a style rule of a sheet declaring `declarations`.
    pub fn into_list_declaring(
        self,
        nesting_parent: StyleNestingParent,
        declarations: super::selector_arena::NamespaceDeclarations,
    ) -> RustParsedSelectorList {
        let nesting = match nesting_parent {
            StyleNestingParent::None => NestingTarget::Root,
            StyleNestingParent::Scope => NestingTarget::Scope,
            StyleNestingParent::Style => NestingTarget::Unbound,
        };
        let mut builder = super::selector_arena::SheetSelectorsBuilder::default();
        builder.declare_namespaces(declarations);
        RustParsedSelectorList {
            selectors: builder.push(&self.selectors, self._names, nesting),
        }
    }

    /// The selectors of a style rule, packed into the arena `selectors` builds, which it reads once
    /// that is frozen, with the ordinal a `&` names the rule by there.
    pub(crate) fn into_rule_list_in(
        self,
        selectors: &mut super::selector_arena::SheetSelectorsBuilder,
        nesting: NestingTarget,
    ) -> (RustParsedSelectorList, Option<RuleOrdinal>) {
        let (selectors, ordinal) = selectors.push_rule(&self.selectors, self._names, nesting);
        (RustParsedSelectorList { selectors }, ordinal)
    }
}

#[expect(
    clippy::result_unit_err,
    reason = "selector parsing distinguishes only success and failure"
)]
pub fn parse_pseudo_element_selector(
    input: TokenizerInput<'_>,
    for_computed_style: bool,
) -> Result<(SelectorRef, PseudoElementType), ()> {
    let filtered = filter_code_points(input);
    let input = filtered.as_input();
    let mut rows = Rows::default();
    rows.fill_from(input)?;
    let mut stream = rows.values(input, false);
    // NB: The parser holds the names it interned until the selector built below leases them.
    let mut parser = SelectorParser::new(Some(&[]));
    let simple = parser.parse_pseudo_element(&mut stream)?;
    if !stream.is_empty() {
        return Err(());
    }
    let SimpleSelector::PseudoElement(pseudo_element) = &simple else {
        unreachable!();
    };
    // https://drafts.csswg.org/cssom/#dom-window-getcomputedstyle
    // Parse pseudoElt as a <pseudo-element-selector>, and let type be the result.
    // NB: Computed style lookup identifies one pseudo-element, as the target of an animation does, so a view-transition
    //     argument must name it exactly.
    if let PseudoElementValue::TransitionName(argument) = &pseudo_element.value
        && (!matches!(argument.name, TransitionNameSelector::Name(_)) || !argument.classes.is_empty())
    {
        return Err(());
    }
    // INTEROP: Firefox and WebKit return an empty style for ::-webkit-file-upload-button.
    if for_computed_style
        && pseudo_element.pseudo_element == PseudoElementType::FileSelectorButton
        && pseudo_element.serialized_name.is_some()
    {
        return Err(());
    }
    let pseudo_element_type = pseudo_element.pseudo_element;
    let mut compounds = SmallVec::new();
    compounds.push(CompoundSelector {
        combinator: Combinator::None,
        is_implicit_universal_anchor: false,
        simple_selectors: smallvec::smallvec![simple],
    });
    let selector = CompiledSelector::from_compounds::<4>(normalize_pseudo_element_transitions(compounds));
    let list = SelectorListRef::pack(&[selector]);
    let selector = list.owned().next().expect("the list holds the selector");
    Ok((selector, pseudo_element_type))
}

/// A parsed selector list, in the arena it is packed into.
#[derive(Clone, Debug, PartialEq)]
pub struct RustParsedSelectorList {
    pub selectors: SelectorListRef,
}

// Parsed selectors and their interned names can be shared across threads.
const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<RustParsedSelectorList>();
};

impl RustParsedSelectorList {
    /// Whether both are the same list of the same arena, not only equal ones.
    #[cfg(any(test, feature = "test-support"))]
    pub fn is_same_list(&self, other: &Self) -> bool {
        self.selectors.is_same_list(&other.selectors)
    }

    #[cfg(test)]
    pub fn selectors(&self) -> &SelectorListRef {
        &self.selectors
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(source: &str) -> RustParsedSelectorList {
        let units: Vec<_> = source.encode_utf16().collect();
        let prefix: Vec<_> = "é".encode_utf16().collect();
        let parsed = parse_selector_list(
            units.as_slice(),
            &[TokenizerInput::Utf16(&prefix)],
            SelectorType::Standalone,
            SelectorParsingMode::Standard,
        );
        parsed.unwrap().into_list(StyleNestingParent::None)
    }

    fn serialize(selector: &SelectorRef) -> Vec<u16> {
        crate::css::selector_serialization::serialize_selector_without_namespaces(selector)
    }

    #[test]
    fn independent_clones_outlive_the_parsed_list_and_each_other() {
        for source in [
            "DIV#test.item[data-name=\"value\"]",
            ":is(.first, :not(#second))",
            ":nth-child(2n+1 of .item)",
            "::slotted(.item)",
            "::part(label)",
        ] {
            let parsed = std::thread::spawn(move || parse(source)).join().unwrap();
            let first = parsed.clone();
            let second = parsed.clone();
            let first_selector = first.selectors.owned().next().unwrap();
            let second_selector = second.selectors.owned().next().unwrap();
            assert_eq!(first_selector.view(), second_selector.view());
            drop(parsed);
            let expected = serialize(&first_selector);
            assert_eq!(serialize(&second_selector), expected);
            assert_eq!(
                first_selector.view().specificity(),
                second_selector.view().specificity()
            );
            drop((first, first_selector));
            assert_eq!(serialize(&second_selector), expected);
        }
    }
}
