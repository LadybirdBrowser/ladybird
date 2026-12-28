/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::css::counter_representation::{
    Algorithm, CounterStyle, ExtendedCjkStyle, GenericSystem, RangeEntry, RegisteredCounterStyles, Symbol, auto_range,
    decimal, symbol,
};
use crate::css::css_enums::{counter_style_system, keyword};
use crate::css::descriptor_block::DescriptorBlockData;
use crate::css::parser::descriptor_parser::resolve_descriptor_integer;
use crate::css::parser::value_parser::equals_ascii_case_insensitive;
use crate::css::rule::{FfiRuleTraversalOrder, NativeRuleType};
use crate::css::static_data::StaticArc;
use crate::css::style::rule_cache::layer_precedences;
use crate::css::style::tree::TreeScopeID;
use crate::css::style_compute::FfiLengthResolutionContext;
use crate::css::style_sheet::NativeStyleSheet;
use crate::css::style_value::{CounterStyleSystemPayload, RetainedStyleValueData, StyleValueData};
use crate::render_state::{BegunRead, DocumentHost};
use libweb_css_parser::css::counter_style::symbol_counts_needed;
use std::collections::HashMap;
use std::sync::Arc;

/// https://drafts.csswg.org/css-counter-styles-3/#counter-style-system
enum System {
    Algorithm(Algorithm),
    Extends(Symbol),
}

/// https://drafts.csswg.org/css-counter-styles-3/#counter-style-range
enum Range {
    Auto,
    Entries(Vec<RangeEntry>),
}

/// What a `@counter-style` rule defines. A descriptor it leaves out comes from the style it
/// extends, or takes its initial value.
struct Definition {
    system: System,
    negative: Option<(Symbol, Symbol)>,
    prefix: Option<Symbol>,
    suffix: Option<Symbol>,
    range: Option<Range>,
    fallback: Option<Symbol>,
    pad: Option<(i32, Symbol)>,
}

/// A `<symbol>`: https://drafts.csswg.org/css-counter-styles-3/#typedef-symbol
fn text(value: &StyleValueData) -> Option<Symbol> {
    match value {
        StyleValueData::String { string, .. } => Some(string.units().into()),
        StyleValueData::CustomIdent { custom_ident } => Some(custom_ident.units().into()),
        _ => None,
    }
}

fn list(value: &StyleValueData) -> &[RetainedStyleValueData] {
    match value {
        StyleValueData::ValueList { values, .. } => values.as_slice(),
        _ => &[],
    }
}

impl Definition {
    /// None when the rule does not define a counter style, though it is still a valid rule.
    fn from_descriptors(
        descriptors: &DescriptorBlockData,
        length_context: &FfiLengthResolutionContext,
    ) -> Option<Self> {
        let descriptor = |name: &str| {
            descriptors
                .descriptors
                .iter()
                .find(|descriptor| equals_ascii_case_insensitive(descriptor.name.units(), name.as_bytes()))
                .map(|descriptor| &*descriptor.value)
        };
        let integer = |value: &RetainedStyleValueData| resolve_descriptor_integer(value.data(), Some(length_context));
        let pair = |value: &StyleValueData| match list(value) {
            [integer_value, symbol] => Some((integer(integer_value)?, text(symbol.data())?)),
            _ => None,
        };
        // https://drafts.csswg.org/css-counter-styles-3/#counter-style-symbols
        // The @counter-style rule must have a valid symbols descriptor if the counter system is
        // cyclic, numeric, alphabetic, symbolic, or fixed, or a valid additive-symbols descriptor if
        // the counter system is additive; otherwise, the @counter-style does not define a counter
        // style (but is still a valid at-rule).
        let (symbols_needed, additive_symbols_needed) = symbol_counts_needed(descriptor("system")).unwrap_or_default();
        let symbols = || {
            let symbols = list(descriptor("symbols")?)
                .iter()
                .map(|symbol| text(symbol.data()))
                .collect::<Option<Vec<_>>>()?;
            (symbols.len() >= symbols_needed).then_some(symbols)
        };
        let system = match descriptor("system").and_then(StyleValueData::as_counter_style_system) {
            // https://drafts.csswg.org/css-counter-styles-3/#extends-system
            // If a @counter-style uses the extends system, it must not contain a symbols or additive-symbols
            // descriptor, or else the @counter-style does not define a counter style (but is still a valid at-rule).
            Some(CounterStyleSystemPayload { kind: 2, .. })
                if descriptor("symbols").is_some() || descriptor("additive-symbols").is_some() =>
            {
                return None;
            }
            Some(CounterStyleSystemPayload { kind: 2, name, .. }) => System::Extends(name.units().into()),
            // https://drafts.csswg.org/css-counter-styles-3/#fixed-system
            Some(CounterStyleSystemPayload {
                kind: 1, first_symbol, ..
            }) => System::Algorithm(Algorithm::Fixed {
                // If it is omitted, the first symbol value is 1.
                first_symbol: match first_symbol.optional_data() {
                    Some(_) => integer(first_symbol)?,
                    None => 1,
                },
                symbols: symbols()?,
            }),
            // https://drafts.csswg.org/css-counter-styles-3/#additive-system
            Some(CounterStyleSystemPayload {
                system: counter_style_system::ADDITIVE,
                ..
            }) => System::Algorithm(Algorithm::Additive(
                list(descriptor("additive-symbols")?)
                    .iter()
                    .map(|tuple| pair(tuple.data()))
                    .collect::<Option<Vec<_>>>()
                    .filter(|tuples| tuples.len() >= additive_symbols_needed)
                    // https://drafts.csswg.org/css-counter-styles-3/#counter-style-symbols
                    // Each weight must be a non-negative integer, and the additive tuples must be specified in order of
                    // strictly descending weight; otherwise, the declaration is invalid and must be ignored.
                    // NB: The parser checked the weights against the viewport of its time, which may have moved.
                    .filter(|tuples| tuples.is_sorted_by(|(weight, _), (next, _)| weight > next))?,
            )),
            // The initial value of system is symbolic.
            system => {
                let system = match system {
                    Some(CounterStyleSystemPayload { system, .. }) => *system,
                    _ => counter_style_system::SYMBOLIC,
                };
                let system = match system {
                    counter_style_system::CYCLIC => GenericSystem::Cyclic,
                    counter_style_system::NUMERIC => GenericSystem::Numeric,
                    counter_style_system::ALPHABETIC => GenericSystem::Alphabetic,
                    _ => GenericSystem::Symbolic,
                };
                System::Algorithm(Algorithm::Generic {
                    system,
                    symbols: symbols()?,
                })
            }
        };
        // The parser only keeps well-formed values, so the rest read as left out if one is not.
        let range = descriptor("range").and_then(|value| {
            if matches!(value, StyleValueData::Keyword { keyword } if *keyword == keyword::AUTO) {
                return Some(Range::Auto);
            }
            // If infinite is used as the first value in a range, it represents negative
            // infinity; if used as the second value, it represents positive infinity.
            let bound = |value: &RetainedStyleValueData, infinite| match value.data() {
                StyleValueData::Keyword { keyword } if *keyword == keyword::INFINITE => Some(infinite),
                _ => integer(value),
            };
            list(value)
                .iter()
                .map(|entry| match list(entry.data()) {
                    [start, end] => {
                        let (start, end) = (bound(start, i32::MIN)?, bound(end, i32::MAX)?);
                        // If the lower bound of any range is higher than the upper bound, the entire descriptor is
                        // invalid and must be ignored.
                        // NB: The viewport may have moved since the parser checked this too.
                        (start <= end).then_some(RangeEntry { start, end })
                    }
                    _ => None,
                })
                .collect::<Option<_>>()
                .map(Range::Entries)
        });
        let negative = descriptor("negative").and_then(|value| match list(value) {
            [prefix] => Some((text(prefix.data())?, Symbol::default())),
            [prefix, suffix] => Some((text(prefix.data())?, text(suffix.data())?)),
            _ => None,
        });
        Some(Self {
            system,
            negative,
            prefix: descriptor("prefix").and_then(text),
            suffix: descriptor("suffix").and_then(text),
            range,
            fallback: descriptor("fallback").and_then(text),
            pad: descriptor("pad").and_then(pair),
        })
    }

    /// The counter style this definition describes under `name`, given `base`: the style its
    /// `extends` names, or for any other system `decimal`, whose descriptors are the initial values.
    fn resolve(&self, name: &[u16], base: &CounterStyle) -> CounterStyle {
        let algorithm = match &self.system {
            System::Algorithm(algorithm) => algorithm.clone(),
            System::Extends(_) => base.algorithm.clone(),
        };
        let range = match (&self.range, &self.system) {
            (Some(Range::Entries(entries)), _) => entries.clone(),
            (None, System::Extends(_)) => base.range.clone(),
            _ => auto_range(&algorithm).unwrap_or_else(|| base.range.clone()),
        };
        let (negative_prefix, negative_suffix) = self
            .negative
            .clone()
            .unwrap_or_else(|| (base.negative_prefix.clone(), base.negative_suffix.clone()));
        let (pad_minimum_length, pad_symbol) = self
            .pad
            .clone()
            .unwrap_or_else(|| (base.pad_minimum_length, base.pad_symbol.clone()));
        CounterStyle {
            name: name.into(),
            algorithm,
            negative_prefix,
            negative_suffix,
            prefix: self.prefix.as_ref().unwrap_or(&base.prefix).clone(),
            suffix: self.suffix.as_ref().unwrap_or(&base.suffix).clone(),
            range,
            fallback: Some(
                self.fallback
                    .as_ref()
                    .or(base.fallback.as_ref())
                    .map_or_else(|| decimal().name.clone(), Clone::clone),
            ),
            pad_minimum_length,
            pad_symbol,
        }
    }
}

/// https://drafts.csswg.org/css-counter-styles-3/#complex-predefined-counters
/// "While authors may define their own counter styles using the @counter-style rule or rely on the
/// set of predefined counter styles, a few counter styles are described by rules that are too
/// complex to be captured by the predefined algorithms."
fn complex_predefined_definitions() -> impl Iterator<Item = (Symbol, Definition)> {
    let definition = |algorithm, negative: Option<&str>, suffix, range, fallback: Option<&str>| Definition {
        system: System::Algorithm(algorithm),
        negative: negative.map(|negative| (symbol(negative), Symbol::default())),
        prefix: None,
        suffix: Some(symbol(suffix)),
        range: Some(Range::Entries(vec![range])),
        fallback: fallback.map(symbol),
        pad: None,
    };
    // https://drafts.csswg.org/css-counter-styles-3/#limited-chinese
    // https://drafts.csswg.org/css-counter-styles-3/#limited-japanese
    // https://drafts.csswg.org/css-counter-styles-3/#limited-korean
    // The fallback is cjk-decimal, and each style has its own negative sign. The Chinese and
    // Japanese styles have the suffix "、" U+3001, the Korean ones ", ".
    // https://drafts.csswg.org/css-counter-styles-3/#extended-range-optional
    // The range is calc(-1 * pow(10, 16) + 1) calc(pow(10, 16) - 1), which an <integer> clamps to
    // its own range.
    use ExtendedCjkStyle::*;
    const SIMPLIFIED: &str = "\u{8D1F}";
    const TRADITIONAL: &str = "\u{8CA0}";
    const JAPANESE: &str = "\u{30DE}\u{30A4}\u{30CA}\u{30B9}";
    const KOREAN: &str = "\u{B9C8}\u{C774}\u{B108}\u{C2A4} ";
    const CJK: [(&str, ExtendedCjkStyle, &str); 10] = [
        ("simp-chinese-informal", SimpChineseInformal, SIMPLIFIED),
        ("simp-chinese-formal", SimpChineseFormal, SIMPLIFIED),
        ("trad-chinese-informal", TradChineseInformal, TRADITIONAL),
        ("trad-chinese-formal", TradChineseFormal, TRADITIONAL),
        // https://drafts.csswg.org/css-counter-styles-3/#cjk-ideographic
        ("cjk-ideographic", TradChineseInformal, TRADITIONAL),
        ("japanese-informal", JapaneseInformal, JAPANESE),
        ("japanese-formal", JapaneseFormal, JAPANESE),
        ("korean-hangul-formal", KoreanHangulFormal, KOREAN),
        ("korean-hanja-informal", KoreanHanjaInformal, KOREAN),
        ("korean-hanja-formal", KoreanHanjaFormal, KOREAN),
    ];
    let every_value = RangeEntry {
        start: i32::MIN,
        end: i32::MAX,
    };
    // https://drafts.csswg.org/css-counter-styles-3/#ethiopic-numeric-counter-style
    // For this system, the name is "ethiopic-numeric", the range is 1 infinite, the suffix is "/ "
    // (U+002F SOLIDUS followed by a U+0020 SPACE), and the rest of the descriptors have their
    // initial value.
    let ethiopic = definition(
        Algorithm::EthiopicNumeric,
        None,
        "/ ",
        RangeEntry {
            start: 1,
            end: i32::MAX,
        },
        None,
    );
    std::iter::once((symbol("ethiopic-numeric"), ethiopic)).chain(CJK.into_iter().map(
        move |(name, style, negative)| {
            let suffix = if negative == KOREAN { ", " } else { "\u{3001}" };
            let definition = definition(
                Algorithm::ExtendedCjk(style),
                Some(negative),
                suffix,
                every_value,
                Some("cjk-decimal"),
            );
            (symbol(name), definition)
        },
    ))
}

/// Whether following `extends` from `name` through a scope's own definitions comes back to it: such a style extends
/// `decimal` instead. One that only leads to a cycle extends the style it names.
/// https://drafts.csswg.org/css-counter-styles-3/#extends-system
fn is_in_a_cycle_of_extends(name: &[u16], definitions: &HashMap<Symbol, Definition>) -> bool {
    let mut current = name;
    // NB: A chain that leads to a cycle without `name` never ends, but passes no more names than there are.
    for _ in 0..definitions.len() {
        let Some(Definition {
            system: System::Extends(extended),
            ..
        }) = definitions.get(current)
        else {
            return false;
        };
        if **extended == *name {
            return true;
        }
        current = extended;
    }
    false
}

/// Registers the style `definitions` holds for `name`, after the one it extends.
fn register(
    name: &[u16],
    definitions: &HashMap<Symbol, Definition>,
    outer_scopes: &[&RegisteredCounterStyles],
    registered: &mut HashMap<Symbol, Arc<CounterStyle>>,
) -> Arc<CounterStyle> {
    if let Some(style) = registered.get(name) {
        return style.clone();
    }
    let definition = &definitions[name];
    let style = match &definition.system {
        System::Algorithm(_) => definition.resolve(name, decimal()),
        System::Extends(extended) => {
            let decimal_name = &*decimal().name;
            let extended = if is_in_a_cycle_of_extends(name, definitions) {
                decimal_name
            } else {
                extended
            };
            // A name the scope does not define is looked up in the outer scopes, and one no scope
            // defines is decimal.
            let base = [extended, decimal_name]
                .into_iter()
                .filter(|candidate| *candidate != name)
                .find_map(|candidate| {
                    if definitions.contains_key(candidate) {
                        return Some(register(candidate, definitions, outer_scopes, registered));
                    }
                    RegisteredCounterStyles::lookup(outer_scopes, candidate).cloned()
                });
            definition.resolve(name, base.as_deref().unwrap_or(decimal()))
        }
    };
    let style = Arc::new(style);
    registered.insert(name.into(), style.clone());
    style
}

/// The `@counter-style` rules in effect in a tree scope, in cascade order.
#[derive(Default)]
pub struct CounterStyleRules(Vec<CounterStyleRule>);

struct CounterStyleRule {
    name: Symbol,
    descriptors: StaticArc<DescriptorBlockData>,
    /// The precedence of the rule's cascade origin: 0 user agent, 1 user, 2 author.
    origin: u8,
    qualified_layer_name: Box<[u16]>,
}

impl CounterStyleRules {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Adds the effective `@counter-style` rules of a later sheet, whose cascade origin has the precedence `origin`.
    pub(crate) fn add_rules_from_sheet(&mut self, sheet: &NativeStyleSheet, origin: u8) {
        // A constructed sheet can be adopted into many shadow trees. Skip the walk in each
        // scope if the unmodified parse rules out counter styles, including through imports.
        let sheet = sheet.rule_sheet();
        if sheet
            .rules()
            .shared_contents()
            .is_some_and(|parsed| !parsed.has_counter_style_rules && !parsed.has_layer_or_import_rules)
        {
            return;
        }
        let preorder = FfiRuleTraversalOrder::Preorder;
        sheet.visit_effective_rule_data(preorder, &[], &mut |rule, layer_prefix, _| {
            if rule.rule_type() == NativeRuleType::CounterStyle {
                self.0.push(CounterStyleRule {
                    name: rule.definition_name().expect("the rule has a name").units().into(),
                    descriptors: rule.descriptors().expect("the rule has descriptors"),
                    origin,
                    qualified_layer_name: layer_prefix.into(),
                });
            }
        });
    }
}

/// Resolves the counter styles the tree scope `tree_scope` registers from `rules`, the
/// `@counter-style` rules in effect in it, and the complex predefined styles when
/// `registers_predefined_styles`. A name the scope does not register is looked up in
/// `outer_scopes`, nearest first. None stands for a scope that registers none, and a scope that
/// registers the styles `previous` holds gets `previous` again.
#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve_counter_styles(
    rules: &CounterStyleRules,
    host: &DocumentHost,
    read: &BegunRead,
    tree_scope: u32,
    registers_predefined_styles: bool,
    outer_scopes: &[&RegisteredCounterStyles],
    previous: Option<&Arc<RegisteredCounterStyles>>,
    length_context: &FfiLengthResolutionContext,
) -> Option<Arc<RegisteredCounterStyles>> {
    let CounterStyleRules(rules) = rules;
    // NB: Asking the style engine waits on it, and the predefined counter styles alone are over a hundred rules in one
    //     layer, so it is asked once, for the layers of every rule.
    let layers = layer_precedences(
        host,
        read,
        TreeScopeID(tree_scope),
        rules.iter().map(|rule| &*rule.qualified_layer_name),
    );
    // A rule wins over the ones before it unless their origin or layer takes precedence, and a
    // complex predefined style is a user agent one.
    let mut winners: HashMap<Symbol, ((u8, u32), Definition)> = HashMap::new();
    if registers_predefined_styles {
        winners.extend(complex_predefined_definitions().map(|(name, definition)| (name, ((0, 0), definition))));
    }
    for (rule, layer) in rules.iter().zip(layers) {
        let Some(definition) = Definition::from_descriptors(&rule.descriptors, length_context) else {
            continue;
        };
        let precedence = (rule.origin, layer);
        if winners.get(&*rule.name).is_some_and(|(winner, _)| *winner > precedence) {
            continue;
        }
        winners.insert(rule.name.clone(), (precedence, definition));
    }
    let definitions: HashMap<Symbol, Definition> = winners
        .into_iter()
        .map(|(name, (_, definition))| (name, definition))
        .collect();
    let mut registered = HashMap::with_capacity(definitions.len());
    for name in definitions.keys() {
        register(name, &definitions, outer_scopes, &mut registered);
    }
    if registered.is_empty() {
        return None;
    }
    let registered = RegisteredCounterStyles(registered);
    if let Some(previous) = previous.filter(|previous| ***previous == registered) {
        return Some(previous.clone());
    }
    Some(Arc::new(registered))
}
