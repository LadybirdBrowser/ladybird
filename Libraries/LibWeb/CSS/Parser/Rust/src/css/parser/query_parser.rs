/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::css::css_enums::keyword_from_ascii_case_insensitive;
use crate::css::css_pixels::CssPixels;
use crate::css::css_string::CssString;
use crate::css::css_tokenizer::{
    ParserSource, ParserString, ParserTokenKind, TextDetacher, TokenizerInput, tokenize_for_parser,
};
use crate::css::ffi_support::{FfiUtf16View, OwnedArc};
use crate::css::media_features::{MediaFeatureEnvironment, query_media_feature};
use crate::css::parser::arbitrary_substitution::environment_variable;
use crate::css::parser::component_value::{
    ComponentKind, ComponentSerializationMode, ComponentValue, consume_a_list_of_component_values, trim_whitespace,
};
use crate::css::parser::fonts_parser::{font_format_is_supported, font_tech_name_is_supported};
use crate::css::parser::syntax_parser::{at_rule_is_supported, supports_declaration_matches};
use crate::css::parser::token_stream::TokenStream;
use crate::css::parser::value_parser::{
    FfiValueParsingContext, FfiValueParsingContextKind, NumericRange, ParseContext, equals_ascii_case_insensitive,
    is_valid_custom_ident, parse_integer_from_stream, parse_length_from_stream, parse_number_from_stream,
    parse_ratio_value_with_context, parse_resolution_from_stream,
};
use crate::css::property_metadata::is_custom_property_name;
use crate::css::selector_operations::contains_unsupported_selector;
use crate::css::selector_parser::{SelectorParsingMode, SelectorType, parse_selector_list};
use crate::css::serialize::{StringUnits, TextSink, serialize_an_identifier, serialize_component_values_to_utf16};
use crate::css::style_compute::{FfiLengthResolutionContext, LENGTH_UNIT_NAMES, absolutize_length, px_length_unit};
use crate::css::style_value::RatioPayload;
use crate::css::style_value::StyleValueData;
use std::cell::Cell;
use std::ffi::c_void;
use std::marker::PhantomData;
use std::sync::Arc;

include!(concat!(env!("OUT_DIR"), "/media_features_generated.rs"));

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct QueryFeatureMetadata {
    name: &'static str,
    allows_range: bool,
}

const SIZE_FEATURES: &[QueryFeatureMetadata] = &[
    QueryFeatureMetadata {
        name: "aspect-ratio",
        allows_range: true,
    },
    QueryFeatureMetadata {
        name: "block-size",
        allows_range: true,
    },
    QueryFeatureMetadata {
        name: "height",
        allows_range: true,
    },
    QueryFeatureMetadata {
        name: "inline-size",
        allows_range: true,
    },
    QueryFeatureMetadata {
        name: "orientation",
        allows_range: false,
    },
    QueryFeatureMetadata {
        name: "width",
        allows_range: true,
    },
];

// https://drafts.csswg.org/css-conditional-5/#scroll-state-container
const SCROLL_STATE_FEATURES: &[QueryFeatureMetadata] = &[
    QueryFeatureMetadata {
        name: "scrollable",
        allows_range: false,
    },
    QueryFeatureMetadata {
        name: "scrolled",
        allows_range: false,
    },
    QueryFeatureMetadata {
        name: "snapped",
        allows_range: false,
    },
    QueryFeatureMetadata {
        name: "stuck",
        allows_range: false,
    },
];

const SCROLL_STATE_FEATURE_SCROLLABLE: u8 = 0;
const SCROLL_STATE_FEATURE_SCROLLED: u8 = 1;
const SCROLL_STATE_FEATURE_SNAPPED: u8 = 2;
const SCROLL_STATE_FEATURE_STUCK: u8 = 3;

// NB: Media feature IDs follow MediaFeatures.json iteration order.
/// Looks up a query feature by name over a table of `(name, allows_range)` entries. The media and
/// size tables come from different generators, so they are matched through this shared accessor.
fn feature_from_name<'a>(table: impl IntoIterator<Item = (&'a str, bool)>, name: &[u16]) -> Option<(u8, bool)> {
    table
        .into_iter()
        .enumerate()
        .find_map(|(id, (candidate, allows_range))| {
            if !equals_ascii_case_insensitive(name, candidate.as_bytes()) {
                return None;
            }
            Some((u8::try_from(id).ok()?, allows_range))
        })
}

pub(crate) fn media_feature_from_name(name: &[u16]) -> Option<(u8, bool)> {
    feature_from_name(
        MEDIA_FEATURES
            .iter()
            .map(|metadata| (metadata.name, metadata.allows_range)),
        name,
    )
}

pub(crate) fn resolve_query_feature(kind: QueryKind, name: &[u16]) -> Option<(u8, bool)> {
    match kind {
        QueryKind::Media => media_feature_from_name(name),
        QueryKind::Size => feature_from_name(
            SIZE_FEATURES
                .iter()
                .map(|metadata| (metadata.name, metadata.allows_range)),
            name,
        ),
        QueryKind::ScrollState => feature_from_name(
            SCROLL_STATE_FEATURES
                .iter()
                .map(|metadata| (metadata.name, metadata.allows_range)),
            name,
        ),
        // INTEROP: As in Chromium and WebKit, only custom properties are supported
        //          style features. Other property names must remain unknown under negation.
        QueryKind::Style => is_custom_property_name(name).then_some((0, false)),
        QueryKind::Supports => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum QueryKind {
    Media,
    Size,
    ScrollState,
    Style,
    Supports,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum MatchResult {
    False,
    True,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SupportsFeatureKind {
    Declaration,
    Selector,
    FontTech,
    FontFormat,
    AtRule,
    Env,
}

/// The window and page inputs for media features.
/// Each pointer is null or names a value that stays readable for `'a`.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct FfiMediaEnvironment<'a> {
    features: *const MediaFeatureEnvironment,
    /// Where the evaluations note how far the viewport may move before one of them answers otherwise, or null.
    steady_viewport: *mut FfiSteadyViewport,
    lent: PhantomData<MediaEnvironment<'a>>,
}

/// The viewport sizes over which every media query evaluated since this was last reset answers what it answered: those
/// wider than `wider_than` and narrower than `narrower_than`, and the same of their heights, in CSS pixels.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct FfiSteadyViewport {
    pub wider_than: f64,
    pub narrower_than: f64,
    pub taller_than: f64,
    pub shorter_than: f64,
}

impl FfiSteadyViewport {
    const NOWHERE: Self = Self {
        wider_than: f64::INFINITY,
        narrower_than: f64::NEG_INFINITY,
        taller_than: f64::INFINITY,
        shorter_than: f64::NEG_INFINITY,
    };

    /// The sizes of these over which comparing the media feature `id`, which is `queried` now, with `value` answers the
    /// same. `value_reads_viewport` says whether `value` itself moves with the viewport.
    fn kept_to_answer(
        mut self,
        id: u8,
        queried: &ResolvedFeatureValue,
        value: &ResolvedFeatureValue,
        value_reads_viewport: bool,
    ) -> Self {
        if value_reads_viewport {
            return Self::NOWHERE;
        }
        let (above, below) = match usize::from(id) {
            media_feature_id::WIDTH => (&mut self.wider_than, &mut self.narrower_than),
            media_feature_id::HEIGHT => (&mut self.taller_than, &mut self.shorter_than),
            media_feature_id::ASPECT_RATIO | media_feature_id::ORIENTATION => return Self::NOWHERE,
            _ => return self,
        };
        match (queried, value) {
            (ResolvedFeatureValue::Length(queried), ResolvedFeatureValue::Length(value)) => {
                if queried <= value {
                    *below = below.min(*value);
                }
                if queried >= value {
                    *above = above.max(*value);
                }
            }
            // An unknown value is unknown at every size.
            (_, ResolvedFeatureValue::Unknown) => {}
            _ => return Self::NOWHERE,
        }
        self
    }
}

#[derive(Clone, Copy)]
pub struct MediaEnvironment<'a> {
    features: Option<&'a MediaFeatureEnvironment>,
    steady_viewport: Option<&'a Cell<FfiSteadyViewport>>,
}

impl<'a> FfiMediaEnvironment<'a> {
    pub fn new(features: Option<&'a MediaFeatureEnvironment>) -> Self {
        Self {
            features: features.map_or(std::ptr::null(), std::ptr::from_ref),
            steady_viewport: std::ptr::null_mut(),
            lent: PhantomData,
        }
    }

    pub fn borrow(&self) -> MediaEnvironment<'a> {
        MediaEnvironment {
            // SAFETY: The features are null or lent for the lifetime of this environment.
            features: unsafe { self.features.as_ref() },
            // SAFETY: The steady viewport is null or valid for 'a, as the type says, and only the thread the
            //         environment is lent on reads and writes it.
            steady_viewport: unsafe { self.steady_viewport.cast::<Cell<FfiSteadyViewport>>().as_ref() },
        }
    }
}

/// The container's sibling count and index, asked for by a value that reads them.
pub(crate) type TreeCounting<'a> = &'a dyn Fn() -> Option<(u64, u64)>;

#[derive(Clone, Copy)]
pub struct ContainerFacts<'a> {
    pub container_available: bool,
    pub size_available: bool,
    pub width: f64,
    pub height: f64,
    pub inline_axis_horizontal: bool,
    pub length_resolution_context: *const c_void,
    pub tree_counting: TreeCounting<'a>,
    // The container's scroll state as of the last post-layout snapshot. The edge sets use the
    // SCROLL_STATE_EDGE_* bits, and the start sides are SCROLL_STATE_SIDE_* values that name the
    // physical side the container's writing mode maps each logical start side to.
    pub scroll_state_available: bool,
    pub stuck: u8,
    pub snapped: u8,
    pub scrollable: u8,
    pub scrolled: u8,
    pub block_start_side: u8,
    pub inline_start_side: u8,
}

pub const SCROLL_STATE_SIDE_TOP: u8 = 0;
pub const SCROLL_STATE_SIDE_RIGHT: u8 = 1;
pub const SCROLL_STATE_SIDE_BOTTOM: u8 = 2;
pub const SCROLL_STATE_SIDE_LEFT: u8 = 3;

pub const SCROLL_STATE_EDGE_TOP: u8 = 1 << SCROLL_STATE_SIDE_TOP;
pub const SCROLL_STATE_EDGE_RIGHT: u8 = 1 << SCROLL_STATE_SIDE_RIGHT;
pub const SCROLL_STATE_EDGE_BOTTOM: u8 = 1 << SCROLL_STATE_SIDE_BOTTOM;
pub const SCROLL_STATE_EDGE_LEFT: u8 = 1 << SCROLL_STATE_SIDE_LEFT;

pub const SCROLL_STATE_SNAPPED_X: u8 = 1 << 0;
pub const SCROLL_STATE_SNAPPED_Y: u8 = 1 << 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum FeatureComparison {
    Equal,
    LessThan,
    LessThanOrEqual,
    GreaterThan,
    GreaterThanOrEqual,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeatureNameType {
    Normal,
    Min,
    Max,
}

/// A query feature's value, kept as its source text rather than the tokens it was parsed from,
/// which hold several times as much. The components the text holds are tokenized again
/// when parsing the value for its feature or serializing its original tokens.
#[derive(Clone, Debug)]
pub struct QueryFeatureValue {
    text: CssString,
    /// The keyword a value that is a lone identifier names, which evaluation reads as it is.
    keyword: Option<u16>,
    /// The parsed value, cached for validation, evaluation and serialization.
    parsed: std::sync::OnceLock<Box<ParsedFeatureValues>>,
}

impl PartialEq for QueryFeatureValue {
    fn eq(&self, other: &Self) -> bool {
        self.text == other.text
    }
}

impl QueryFeatureValue {
    pub fn new(components: &[ComponentValue]) -> Self {
        let components = trim_whitespace(components);
        let keyword = match components {
            [component] => component.ident().and_then(keyword_from_ascii_case_insensitive),
            _ => None,
        };
        Self {
            text: source_text(components),
            keyword,
            parsed: std::sync::OnceLock::new(),
        }
    }

    /// The components of the value, without the whitespace around them.
    pub fn components(&self) -> Vec<ComponentValue> {
        components_from_source(TokenizerInput::Utf16(self.text.units())).unwrap_or_default()
    }

    // https://drafts.csswg.org/mediaqueries-4/#typedef-mq-boolean
    // <mq-boolean> = <integer [0,1]>
    fn media_boolean(integer: &StyleValueData) -> Option<&StyleValueData> {
        // INTEROP: Check the rounded value of a calculation when it is known at parse time.
        match integer {
            StyleValueData::Integer { value: 0 | 1 } => Some(integer),
            StyleValueData::Calculated { .. }
                if crate::css::calc::resolve_calculated_integer_without_context(integer)
                    .is_none_or(|value| matches!(value, 0 | 1)) =>
            {
                Some(integer)
            }
            _ => None,
        }
    }

    fn media_numeric_value<'a>(
        types: u8,
        parse: impl Fn(FeatureValueParse) -> Option<&'a StyleValueData>,
    ) -> Option<&'a StyleValueData> {
        if types & MEDIA_FEATURE_VALUE_BOOLEAN != 0 {
            Self::media_boolean(parse(FeatureValueParse::Integer)?)
        } else if types & MEDIA_FEATURE_VALUE_INTEGER != 0 {
            parse(FeatureValueParse::Integer)
        } else if types & MEDIA_FEATURE_VALUE_NUMBER != 0 {
            parse(FeatureValueParse::Number)
        } else if types & MEDIA_FEATURE_VALUE_RATIO != 0 {
            parse(FeatureValueParse::Ratio)
        } else if types & MEDIA_FEATURE_VALUE_LENGTH != 0 {
            parse(FeatureValueParse::Length)
        } else if types & MEDIA_FEATURE_VALUE_RESOLUTION != 0 {
            parse(FeatureValueParse::Resolution)
        } else {
            None
        }
    }

    fn parsed_media_numeric_value(&self, types: u8) -> Option<&StyleValueData> {
        Self::media_numeric_value(types, |kind| self.parsed_as(kind))
    }

    fn for_feature(components: &[ComponentValue], query: QueryKind, id: u8) -> Option<Self> {
        let value = Self::new(components);
        if query != QueryKind::Media {
            return Some(value);
        }

        // INTEROP: Leave unrecognized values to <general-enclosed>, preserving the original text.
        let metadata = &MEDIA_FEATURES[usize::from(id)];
        if let Some(keyword) = value.keyword {
            return metadata.accepted_keywords.contains(&keyword).then_some(value);
        }

        // NB: Validate both bounds before evaluation, even when the first comparison alone would be false.
        // OPTIMIZATION: Cache the parse of the original tokens while they are still available.
        let parse = |kind| {
            value.parsed_with(kind, || {
                parse_feature_value_as(components, kind, FeatureValueQuery::Media)
            })
        };
        let types = metadata.accepted_value_types;
        let valid = Self::media_numeric_value(types, parse).is_some()
            || (types & MEDIA_FEATURE_VALUE_LENGTH != 0
                && feature_value_is_calculated_zero(parse(FeatureValueParse::Number), None, None));
        valid.then_some(value)
    }

    /// What the value parses to as `kind`, which it is parsed to the first time it is asked for.
    fn parsed_as(&self, kind: FeatureValueParse) -> Option<&StyleValueData> {
        self.parsed_in(kind, FeatureValueQuery::Media)
    }

    /// What the value of a feature of `query` parses to as `kind`, as `parsed_as` says.
    fn parsed_in(&self, kind: FeatureValueParse, query: FeatureValueQuery) -> Option<&StyleValueData> {
        self.parsed_with(kind, || parse_feature_value_as(&self.components(), kind, query))
    }

    fn parsed_with(
        &self,
        kind: FeatureValueParse,
        parse: impl Fn() -> Option<StyleValueData>,
    ) -> Option<&StyleValueData> {
        let parsed = self.parsed.get_or_init(|| {
            Box::new(ParsedFeatureValues {
                first_kind: kind,
                first: parse(),
                others: std::sync::OnceLock::new(),
            })
        });
        if parsed.first_kind as usize == kind as usize {
            return parsed.first.as_ref();
        }
        parsed.others.get_or_init(Box::default)[kind as usize]
            .get_or_init(parse)
            .as_ref()
    }
}

/// What a query feature's value parses to, by what it was parsed as. Parsing does not depend on the environment a query
/// is evaluated in, so each evaluation only resolves what the first one parsed.
/// NB: Evaluation mostly parses a value as one kind only, the one it is asked as first, so what it parses to as the
///     other kinds is kept apart, which only a value that is asked as another kind too has.
#[derive(Clone)]
struct ParsedFeatureValues {
    first_kind: FeatureValueParse,
    first: Option<StyleValueData>,
    others: std::sync::OnceLock<Box<[std::sync::OnceLock<Option<StyleValueData>>; FeatureValueParse::COUNT]>>,
}

impl std::fmt::Debug for ParsedFeatureValues {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("ParsedFeatureValues")
    }
}

/// The kind of query a feature value belongs to, which it keeps for its whole life.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FeatureValueQuery {
    Media,
    /// https://drafts.csswg.org/css-values-5/#tree-counting
    /// A container's size feature may count the container's siblings, where a media feature has no element to count.
    ContainerSize,
}

#[derive(Clone, Copy)]
enum FeatureValueParse {
    Integer,
    Length,
    Number,
    Ratio,
    Resolution,
}

impl FeatureValueParse {
    const COUNT: usize = Self::Resolution as usize + 1;
}

#[derive(Clone, Debug, PartialEq)]
pub enum QueryFeature {
    Boolean {
        id: u8,
    },
    Plain {
        id: u8,
        name_type: FeatureNameType,
        value: QueryFeatureValue,
    },
    /// Each side boxed, so that every other feature, and every expression, stays small.
    Range {
        id: u8,
        left: Option<Box<(QueryFeatureValue, FeatureComparison)>>,
        right: Option<Box<(FeatureComparison, QueryFeatureValue)>>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum SupportsFeature {
    /// A declaration or selector is evaluated as it is parsed and kept as its source text, which
    /// serializing the condition reads.
    Declaration {
        text: CssString,
        matches: bool,
    },
    Selector {
        text: CssString,
        matches: bool,
    },
    FontTech {
        name: ParserString,
        matches: bool,
    },
    FontFormat {
        name: ParserString,
        matches: bool,
    },
    AtRule {
        name: ParserString,
        matches: bool,
    },
    Env {
        name: ParserString,
        matches: bool,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum StyleRangeValue {
    Property(ParserString),
    Components(Vec<ComponentValue>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum StyleFeature {
    Boolean(ParserString),
    Plain {
        name: ParserString,
        value: Vec<ComponentValue>,
        original_source: ParserString,
        original_value_source: ParserString,
    },
    Range {
        left: StyleRangeValue,
        left_comparison: FeatureComparison,
        middle: StyleRangeValue,
        right: Option<(FeatureComparison, StyleRangeValue)>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Expression {
    Not(Box<Expression>),
    And(Vec<Expression>),
    Or(Vec<Expression>),
    InParens(Box<Expression>),
    /// A `<general-enclosed>`, kept as its source text: it only serializes.
    GeneralEnclosed {
        text: CssString,
        result: MatchResult,
    },
    GeneralEnclosedValues {
        text: CssString,
        result: MatchResult,
    },
    QueryFeature(QueryFeature),
    SupportsFeature(SupportsFeature),
    StyleFunction(Box<Expression>),
    /// Boxed, as the largest feature, so that the expressions of other features stay small.
    StyleFeature(Box<StyleFeature>),
    ScrollStateFunction(Box<Expression>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MediaQueryModifier {
    Not,
    Only,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MediaQuery {
    modifier: Option<MediaQueryModifier>,
    pub media_type: Option<CssString>,
    pub condition: Option<Expression>,
    pub valid: bool,
}

fn is_ident(value: &ComponentValue, expected: &[u8]) -> bool {
    value
        .ident()
        .is_some_and(|value| equals_ascii_case_insensitive(value, expected))
}

fn parenthesized_values(value: &ComponentValue) -> Option<&[ComponentValue]> {
    match &value.kind {
        ComponentKind::SimpleBlock {
            opening: ParserTokenKind::OpenParen,
            values,
        } => Some(values),
        _ => None,
    }
}

fn original_source(values: &[ComponentValue]) -> ParserString {
    ParserString::from(
        values
            .iter()
            .flat_map(|component| component.original_source_text.iter())
            .collect::<Vec<_>>()
            .into_boxed_slice(),
    )
}

/// The source text `values` were tokenized from.
fn source_text(values: &[ComponentValue]) -> CssString {
    // NB: Query values can be tokenized again. Preserve comments between tokens
    //     so that, for example, 1/**/px doesn't turn into a dimension.
    let text: smallvec::SmallVec<[u16; 128]> = match values {
        [] => smallvec::SmallVec::new(),
        [value] => value.original_source_text.iter().collect(),
        [first, .., last] => {
            let Some(source) = ParserSource::covering(&first.original_source_text, &last.original_source_text) else {
                return CssString::from_utf16(&serialize_component_values_to_utf16(
                    values,
                    ComponentSerializationMode::Retokenize,
                ));
            };
            source.iter().collect()
        }
    };
    CssString::from_utf16(&text)
}

fn components_from_source<'a>(source: impl Into<TokenizerInput<'a>>) -> Option<Vec<ComponentValue>> {
    consume_a_list_of_component_values(tokenize_for_parser(source)).ok()
}

fn contains_only_any_value(values: &[ComponentValue]) -> bool {
    values.iter().all(|value| match &value.kind {
        ComponentKind::Function { values, .. } | ComponentKind::SimpleBlock { values, .. } => {
            contains_only_any_value(values)
        }
        ComponentKind::Token(
            ParserTokenKind::EndOfFile
            | ParserTokenKind::BadString
            | ParserTokenKind::BadUrl
            | ParserTokenKind::Function(_)
            | ParserTokenKind::OpenCurly
            | ParserTokenKind::OpenParen
            | ParserTokenKind::OpenSquare
            | ParserTokenKind::CloseCurly
            | ParserTokenKind::CloseParen
            | ParserTokenKind::CloseSquare,
        ) => false,
        ComponentKind::Token(_) => true,
    })
}

fn contains_only_declaration_value(values: &[ComponentValue]) -> bool {
    contains_only_any_value(values)
        && values.iter().all(|value| {
            !matches!(value.kind, ComponentKind::Token(ParserTokenKind::Semicolon)) && !value.is_delim(b'!')
        })
        && crate::css::parser::arbitrary_substitution::collect_arbitrary_substitution_function_presence(
            values,
            &mut Default::default(),
        )
        .is_ok()
}

pub fn strip_important(values: &[ComponentValue]) -> &[ComponentValue] {
    let values = trim_whitespace(values);
    let Some(last) = values.last() else {
        return values;
    };
    let Some(name) = last.ident() else {
        return values;
    };
    if !equals_ascii_case_insensitive(name, b"important") {
        return values;
    }
    let important_start = values[..values.len() - 1]
        .iter()
        .rposition(|value| !value.is_whitespace());
    let Some(important_start) = important_start else {
        return values;
    };
    if !values[important_start].is_delim(b'!') {
        return values;
    }
    trim_whitespace(&values[..important_start])
}

fn parse_general_enclosed(stream: &mut TokenStream<'_>, result: MatchResult) -> Option<Expression> {
    let mut transaction = stream.begin_transaction();
    transaction.discard_whitespace();
    let component = transaction.consume_a_token();
    let values = match &component.kind {
        ComponentKind::Function { values, .. } => values.as_ref(),
        ComponentKind::SimpleBlock {
            opening: ParserTokenKind::OpenParen,
            values,
        } => values.as_ref(),
        _ => return None,
    };
    if !contains_only_any_value(values) {
        return None;
    }
    let text = source_text(std::slice::from_ref(component));
    transaction.commit();
    Some(Expression::GeneralEnclosed { text, result })
}

fn parse_boolean_expression_group<F>(
    stream: &mut TokenStream<'_>,
    result_for_general_enclosed: MatchResult,
    parse_test: &F,
) -> Option<Expression>
where
    F: Fn(&mut TokenStream<'_>) -> Option<Expression>,
{
    let first = stream.next_token();
    if let Some(values) = parenthesized_values(first) {
        let mut transaction = stream.begin_transaction();
        transaction.discard_a_token();
        transaction.discard_whitespace();
        let mut child_stream = TokenStream::new(values);
        if let Some(mut expression) =
            parse_boolean_expression(&mut child_stream, result_for_general_enclosed, parse_test)
            && child_stream.is_empty()
        {
            if let Expression::GeneralEnclosedValues { text, .. } = &mut expression {
                *text = source_text(values);
            }
            transaction.commit();
            return Some(Expression::InParens(Box::new(expression)));
        }
        if trim_whitespace(values)
            .first()
            .is_some_and(|value| is_ident(value, b"not"))
        {
            return None;
        }
    }

    parse_test(stream).or_else(|| parse_general_enclosed(stream, result_for_general_enclosed))
}

pub(crate) fn parse_boolean_expression<F>(
    stream: &mut TokenStream<'_>,
    result_for_general_enclosed: MatchResult,
    parse_test: &F,
) -> Option<Expression>
where
    F: Fn(&mut TokenStream<'_>) -> Option<Expression>,
{
    let mut transaction = stream.begin_transaction();
    transaction.discard_whitespace();

    if is_ident(transaction.next_token(), b"not") {
        transaction.discard_a_token();
        transaction.discard_whitespace();
        let child = parse_boolean_expression_group(&mut transaction, result_for_general_enclosed, parse_test)?;
        transaction.discard_whitespace();
        transaction.commit();
        return Some(Expression::Not(Box::new(child)));
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Combinator {
        And,
        Or,
    }

    let mut children = Vec::new();
    let mut combinator = None;
    while transaction.has_next_token() {
        if !children.is_empty() {
            let next_combinator = if is_ident(transaction.next_token(), b"and") {
                Combinator::And
            } else if is_ident(transaction.next_token(), b"or") {
                Combinator::Or
            } else {
                return None;
            };
            transaction.discard_a_token();
            if combinator.is_some_and(|combinator| combinator != next_combinator) {
                return None;
            }
            combinator = Some(next_combinator);
        }

        transaction.discard_whitespace();
        children.push(parse_boolean_expression_group(
            &mut transaction,
            result_for_general_enclosed,
            parse_test,
        )?);
        transaction.discard_whitespace();
    }

    if children.is_empty() {
        return None;
    }
    transaction.commit();
    if children.len() == 1 {
        return children.pop();
    }
    match combinator? {
        Combinator::And => Some(Expression::And(children)),
        Combinator::Or => Some(Expression::Or(children)),
    }
}

fn parse_feature_comparison(stream: &mut TokenStream<'_>) -> Option<FeatureComparison> {
    let mut transaction = stream.begin_transaction();
    transaction.discard_whitespace();
    if transaction.next_token().is_delim(b'=') {
        transaction.discard_a_token();
        transaction.commit();
        return Some(FeatureComparison::Equal);
    }
    let comparison = if transaction.next_token().is_delim(b'<') {
        FeatureComparison::LessThan
    } else if transaction.next_token().is_delim(b'>') {
        FeatureComparison::GreaterThan
    } else {
        return None;
    };
    transaction.discard_a_token();
    let comparison = if transaction.next_token().is_delim(b'=') {
        transaction.discard_a_token();
        match comparison {
            FeatureComparison::LessThan => FeatureComparison::LessThanOrEqual,
            FeatureComparison::GreaterThan => FeatureComparison::GreaterThanOrEqual,
            _ => unreachable!(),
        }
    } else {
        comparison
    };
    transaction.commit();
    Some(comparison)
}

fn comparisons_match(left: FeatureComparison, right: FeatureComparison) -> bool {
    matches!(
        (left, right),
        (
            FeatureComparison::LessThan | FeatureComparison::LessThanOrEqual,
            FeatureComparison::LessThan | FeatureComparison::LessThanOrEqual
        ) | (
            FeatureComparison::GreaterThan | FeatureComparison::GreaterThanOrEqual,
            FeatureComparison::GreaterThan | FeatureComparison::GreaterThanOrEqual
        )
    )
}

fn is_feature_value_component(value: &ComponentValue) -> bool {
    match &value.kind {
        ComponentKind::Function { .. } | ComponentKind::SimpleBlock { .. } => true,
        ComponentKind::Token(ParserTokenKind::Delim(value)) => !matches!(*value, 0x3c..=0x3e),
        ComponentKind::Token(
            ParserTokenKind::Ident(_)
            | ParserTokenKind::AtKeyword(_)
            | ParserTokenKind::Hash { .. }
            | ParserTokenKind::String(_)
            | ParserTokenKind::BadString
            | ParserTokenKind::Url(_)
            | ParserTokenKind::BadUrl
            | ParserTokenKind::Number { .. }
            | ParserTokenKind::Percentage { .. }
            | ParserTokenKind::Dimension { .. }
            | ParserTokenKind::Whitespace
            | ParserTokenKind::Comma,
        ) => true,
        ComponentKind::Token(_) => false,
    }
}

fn parse_feature_value(stream: &mut TokenStream<'_>, kind: QueryKind, id: u8) -> Option<QueryFeatureValue> {
    let mut transaction = stream.begin_transaction();
    transaction.discard_whitespace();
    let start = transaction.current_index();
    while transaction.has_next_token() && is_feature_value_component(transaction.next_token()) {
        transaction.discard_a_token();
    }
    let components = trim_whitespace(transaction.tokens_since(start));
    if components.is_empty() {
        return None;
    }
    let value = QueryFeatureValue::for_feature(components, kind, id)?;
    transaction.commit();
    Some(value)
}

fn parse_feature_name<R>(
    stream: &mut TokenStream<'_>,
    kind: QueryKind,
    allow_min_max_prefix: bool,
    resolve_feature: &R,
) -> Option<(FeatureNameType, u8, bool)>
where
    R: Fn(QueryKind, &[u16]) -> Option<(u8, bool)>,
{
    let mut transaction = stream.begin_transaction();
    let name = transaction.consume_a_token().ident()?;
    if let Some((id, allows_range)) = resolve_feature(kind, name) {
        transaction.commit();
        return Some((FeatureNameType::Normal, id, allows_range));
    }
    if !allow_min_max_prefix || name.len() <= 4 {
        return None;
    }
    // https://compat.spec.whatwg.org/#css-media-queries-webkit-device-pixel-ratio
    // The range prefix goes after "-webkit-" for this feature.
    if kind == QueryKind::Media
        && name.len() > 12
        && equals_ascii_case_insensitive(&name[..8], b"-webkit-")
        && equals_ascii_case_insensitive(&name[12..], b"device-pixel-ratio")
    {
        let name_type = if equals_ascii_case_insensitive(&name[8..12], b"min-") {
            FeatureNameType::Min
        } else if equals_ascii_case_insensitive(&name[8..12], b"max-") {
            FeatureNameType::Max
        } else {
            return None;
        };
        let (id, allows_range) = resolve_feature(kind, &[&name[..8], &name[12..]].concat())?;
        transaction.commit();
        return Some((name_type, id, allows_range));
    }
    let name_type = if equals_ascii_case_insensitive(&name[..4], b"min-") {
        FeatureNameType::Min
    } else if equals_ascii_case_insensitive(&name[..4], b"max-") {
        FeatureNameType::Max
    } else {
        return None;
    };
    if kind == QueryKind::Media && equals_ascii_case_insensitive(&name[4..], b"-webkit-device-pixel-ratio") {
        return None;
    }
    let (id, allows_range) = resolve_feature(kind, &name[4..])?;
    if !allows_range {
        return None;
    }
    transaction.commit();
    Some((name_type, id, allows_range))
}

fn parse_query_feature<R>(stream: &mut TokenStream<'_>, kind: QueryKind, resolve_feature: &R) -> Option<QueryFeature>
where
    R: Fn(QueryKind, &[u16]) -> Option<(u8, bool)>,
{
    {
        let mut transaction = stream.begin_transaction();
        transaction.discard_whitespace();
        if let Some((_, id, _)) = parse_feature_name(&mut transaction, kind, false, resolve_feature) {
            transaction.discard_whitespace();
            if !transaction.has_next_token() {
                transaction.commit();
                return Some(QueryFeature::Boolean { id });
            }
        }
    }
    {
        let mut transaction = stream.begin_transaction();
        transaction.discard_whitespace();
        if let Some((name_type, id, _)) = parse_feature_name(&mut transaction, kind, true, resolve_feature) {
            transaction.discard_whitespace();
            if transaction.next_token().is_colon() {
                transaction.discard_a_token();
                let value = parse_feature_value(&mut transaction, kind, id)?;
                transaction.discard_whitespace();
                if !transaction.has_next_token() {
                    transaction.commit();
                    return Some(QueryFeature::Plain { id, name_type, value });
                }
            }
        }
    }
    {
        let mut transaction = stream.begin_transaction();
        transaction.discard_whitespace();
        if let Some((_, id, true)) = parse_feature_name(&mut transaction, kind, false, resolve_feature) {
            transaction.discard_whitespace();
            let comparison = parse_feature_comparison(&mut transaction)?;
            let value = parse_feature_value(&mut transaction, kind, id)?;
            transaction.discard_whitespace();
            if !transaction.has_next_token() {
                transaction.commit();
                return Some(QueryFeature::Range {
                    id,
                    left: None,
                    right: Some(Box::new((comparison, value))),
                });
            }
        }
    }

    let mut transaction = stream.begin_transaction();
    transaction.discard_whitespace();
    let start = transaction.current_index();
    while transaction.has_next_token() {
        let mut lookahead = transaction.clone();
        if parse_feature_comparison(&mut lookahead).is_some() {
            break;
        }
        transaction.discard_a_token();
    }
    let left_components = trim_whitespace(transaction.tokens_since(start));
    if left_components.is_empty() {
        return None;
    }
    let left_comparison = parse_feature_comparison(&mut transaction)?;
    transaction.discard_whitespace();
    let (_, id, true) = parse_feature_name(&mut transaction, kind, false, resolve_feature)? else {
        return None;
    };
    let left = QueryFeatureValue::for_feature(left_components, kind, id)?;
    transaction.discard_whitespace();
    if !transaction.has_next_token() {
        transaction.commit();
        return Some(QueryFeature::Range {
            id,
            left: Some(Box::new((left, left_comparison))),
            right: None,
        });
    }
    let right_comparison = parse_feature_comparison(&mut transaction)?;
    let right = parse_feature_value(&mut transaction, kind, id)?;
    transaction.discard_whitespace();
    if transaction.has_next_token()
        || !comparisons_match(left_comparison, right_comparison)
        || left_comparison == FeatureComparison::Equal
    {
        return None;
    }
    transaction.commit();
    Some(QueryFeature::Range {
        id,
        left: Some(Box::new((left, left_comparison))),
        right: Some(Box::new((right_comparison, right))),
    })
}

fn parse_media_feature<R>(stream: &mut TokenStream<'_>, resolve_feature: &R) -> Option<Expression>
where
    R: Fn(QueryKind, &[u16]) -> Option<(u8, bool)>,
{
    let mut transaction = stream.begin_transaction();
    transaction.discard_whitespace();
    let first = transaction.next_token();
    let values = parenthesized_values(first)?;
    transaction.discard_a_token();
    let mut inner = TokenStream::new(values);
    let feature = parse_query_feature(&mut inner, QueryKind::Media, resolve_feature)?;
    inner.discard_whitespace();
    if inner.has_next_token() {
        return None;
    }
    transaction.commit();
    Some(Expression::QueryFeature(feature))
}

pub(crate) fn parse_media_condition<R>(values: &[ComponentValue], resolve_feature: &R) -> Option<Expression>
where
    R: Fn(QueryKind, &[u16]) -> Option<(u8, bool)>,
{
    let mut stream = TokenStream::new(values);
    let expression = parse_boolean_expression(&mut stream, MatchResult::Unknown, &|stream| {
        parse_media_feature(stream, resolve_feature)
    })?;
    stream.discard_whitespace();
    (!stream.has_next_token()).then_some(expression)
}

fn parse_media_feature_from_source<'a, R>(
    source: impl Into<TokenizerInput<'a>>,
    resolve_feature: &R,
) -> Option<Expression>
where
    R: Fn(QueryKind, &[u16]) -> Option<(u8, bool)>,
{
    let values = components_from_source(source)?;
    let mut stream = TokenStream::new(&values);
    let expression = Expression::QueryFeature(parse_query_feature(&mut stream, QueryKind::Media, resolve_feature)?);
    stream.discard_whitespace();
    (!stream.has_next_token()).then_some(expression)
}

pub(crate) fn invalid_media_query() -> MediaQuery {
    MediaQuery {
        modifier: Some(MediaQueryModifier::Not),
        media_type: Some(CssString::from_utf16(&"all".encode_utf16().collect::<Vec<_>>())),
        condition: None,
        valid: false,
    }
}

fn parse_media_type(stream: &mut TokenStream<'_>) -> Option<CssString> {
    let mut transaction = stream.begin_transaction();
    transaction.discard_whitespace();
    let name = transaction.consume_a_token().ident()?;
    if [b"layer".as_slice(), b"not", b"and", b"only", b"or"]
        .iter()
        .any(|reserved| equals_ascii_case_insensitive(name, reserved))
    {
        return None;
    }
    let name = CssString::from_utf16(name);
    transaction.commit();
    Some(name)
}

fn parse_one_media_query<R>(values: &[ComponentValue], resolve_feature: &R) -> MediaQuery
where
    R: Fn(QueryKind, &[u16]) -> Option<(u8, bool)>,
{
    let mut stream = TokenStream::new(values);
    stream.discard_whitespace();
    {
        let mut condition_stream = stream.clone();
        if let Some(condition) = parse_boolean_expression(&mut condition_stream, MatchResult::Unknown, &|stream| {
            parse_media_feature(stream, resolve_feature)
        }) {
            condition_stream.discard_whitespace();
            if !condition_stream.has_next_token() {
                return MediaQuery {
                    modifier: None,
                    media_type: None,
                    condition: Some(condition),
                    valid: true,
                };
            }
        }
    }

    let modifier = if is_ident(stream.next_token(), b"not") {
        stream.discard_a_token();
        stream.discard_whitespace();
        Some(MediaQueryModifier::Not)
    } else if is_ident(stream.next_token(), b"only") {
        stream.discard_a_token();
        stream.discard_whitespace();
        Some(MediaQueryModifier::Only)
    } else {
        None
    };
    let Some(media_type) = parse_media_type(&mut stream) else {
        return invalid_media_query();
    };
    stream.discard_whitespace();
    if !stream.has_next_token() {
        return MediaQuery {
            modifier,
            media_type: Some(media_type),
            condition: None,
            valid: true,
        };
    }
    if !is_ident(stream.next_token(), b"and") {
        return invalid_media_query();
    }
    stream.discard_a_token();
    let condition = parse_boolean_expression(&mut stream, MatchResult::Unknown, &|stream| {
        parse_media_feature(stream, resolve_feature)
    });
    stream.discard_whitespace();
    let Some(condition) = condition else {
        return invalid_media_query();
    };
    if stream.has_next_token() || matches!(condition, Expression::Or(_)) {
        return invalid_media_query();
    }
    MediaQuery {
        modifier,
        media_type: Some(media_type),
        condition: Some(condition),
        valid: true,
    }
}

pub(crate) fn parse_media_query_list_from_component_values<R>(
    values: &[ComponentValue],
    resolve_feature: &R,
) -> Vec<MediaQuery>
where
    R: Fn(QueryKind, &[u16]) -> Option<(u8, bool)>,
{
    if trim_whitespace(values).is_empty() {
        return Vec::new();
    }
    let mut result = Vec::new();
    let mut start = 0;
    for index in 0..=values.len() {
        if index == values.len() || values[index].is_comma() {
            result.push(parse_one_media_query(&values[start..index], resolve_feature));
            start = index + 1;
        }
    }
    result
}

pub(crate) fn parse_media_query_list<'a, R>(
    source: impl Into<TokenizerInput<'a>>,
    resolve_feature: &R,
) -> Option<Vec<MediaQuery>>
where
    R: Fn(QueryKind, &[u16]) -> Option<(u8, bool)>,
{
    let values = components_from_source(source)?;
    Some(parse_media_query_list_from_component_values(&values, resolve_feature))
}

fn single_ident(values: &[ComponentValue]) -> Option<ParserString> {
    let values = trim_whitespace(values);
    (values.len() == 1).then(|| values[0].ident_string()).flatten().cloned()
}

fn looks_like_supports_declaration(values: &[ComponentValue]) -> bool {
    let values = trim_whitespace(values);
    let Some((name, remainder)) = values.split_first() else {
        return false;
    };
    let Some(colon_index) = remainder.iter().position(|value| !value.is_whitespace()) else {
        return false;
    };
    let colon = &remainder[colon_index];
    let value = &remainder[colon_index + 1..];
    name.ident().is_some()
        && colon.is_colon()
        && value
            .iter()
            .all(|value| !matches!(value.kind, ComponentKind::Token(ParserTokenKind::Semicolon)))
}

fn supports_feature_text(component: &ComponentValue) -> CssString {
    // NB: The tokens inside the parentheses omit comments, including ones
    //     separating tokens that would otherwise merge when parsed again.
    let source = &component.original_source_text;
    let length = source.len() - component.opening_source_length - component.closing_source_length;
    let text: smallvec::SmallVec<[u16; 128]> = source
        .iter()
        .skip(component.opening_source_length)
        .take(length)
        .collect();
    CssString::from_utf16(&text)
}

pub(crate) fn supports_feature_matches(
    context: &ParseContext,
    declared_namespaces: &[TokenizerInput<'_>],
    kind: SupportsFeatureKind,
    value: &[u16],
) -> bool {
    match kind {
        SupportsFeatureKind::Declaration => supports_declaration_matches(context, value),
        SupportsFeatureKind::Selector => {
            let Ok(selectors) = parse_selector_list(
                value,
                declared_namespaces,
                SelectorType::Standalone,
                SelectorParsingMode::Standard,
            ) else {
                return false;
            };
            selectors.selectors.len() == 1 && !contains_unsupported_selector(&selectors.selectors[0])
        }
        SupportsFeatureKind::FontTech => font_tech_name_is_supported(value),
        SupportsFeatureKind::FontFormat => font_format_is_supported(value),
        SupportsFeatureKind::AtRule => at_rule_is_supported(value),
        SupportsFeatureKind::Env => environment_variable(value).is_some(),
    }
}

fn parse_supports_feature<E>(stream: &mut TokenStream<'_>, evaluate_feature: &E) -> Option<Expression>
where
    E: Fn(SupportsFeatureKind, &[u16]) -> bool,
{
    let mut transaction = stream.begin_transaction();
    transaction.discard_whitespace();
    let first = transaction.consume_a_token();
    if let Some(values) = parenthesized_values(first) {
        let values = trim_whitespace(values);
        if looks_like_supports_declaration(values) && contains_only_any_value(values) {
            let text = supports_feature_text(first);
            let matches = evaluate_feature(SupportsFeatureKind::Declaration, text.units());
            transaction.commit();
            return Some(Expression::InParens(Box::new(Expression::SupportsFeature(
                SupportsFeature::Declaration { text, matches },
            ))));
        }
        return None;
    }
    let (name, values) = first.function()?;
    if equals_ascii_case_insensitive(name, b"selector") {
        let text = supports_feature_text(first);
        let matches = evaluate_feature(SupportsFeatureKind::Selector, text.units());
        transaction.commit();
        return Some(Expression::SupportsFeature(SupportsFeature::Selector { text, matches }));
    }
    let (kind, name) = if equals_ascii_case_insensitive(name, b"font-tech") {
        (SupportsFeatureKind::FontTech, single_ident(values)?.as_ref().to_vec())
    } else if equals_ascii_case_insensitive(name, b"font-format") {
        (SupportsFeatureKind::FontFormat, single_ident(values)?.as_ref().to_vec())
    } else if equals_ascii_case_insensitive(name, b"env") {
        (SupportsFeatureKind::Env, single_ident(values)?.as_ref().to_vec())
    } else if equals_ascii_case_insensitive(name, b"at-rule") {
        let values = trim_whitespace(values);
        let [value] = values else {
            return None;
        };
        let ComponentKind::Token(ParserTokenKind::AtKeyword(name)) = &value.kind else {
            return None;
        };
        (SupportsFeatureKind::AtRule, name.as_ref().to_vec())
    } else {
        return None;
    };
    let matches = evaluate_feature(kind, &name);
    let feature = match kind {
        SupportsFeatureKind::FontTech => SupportsFeature::FontTech {
            name: ParserString::from(name.into_boxed_slice()),
            matches,
        },
        SupportsFeatureKind::FontFormat => SupportsFeature::FontFormat {
            name: ParserString::from(name.into_boxed_slice()),
            matches,
        },
        SupportsFeatureKind::AtRule => SupportsFeature::AtRule {
            name: ParserString::from(name.into_boxed_slice()),
            matches,
        },
        SupportsFeatureKind::Env => SupportsFeature::Env {
            name: ParserString::from(name.into_boxed_slice()),
            matches,
        },
        SupportsFeatureKind::Declaration | SupportsFeatureKind::Selector => unreachable!(),
    };
    transaction.commit();
    Some(Expression::SupportsFeature(feature))
}

pub(crate) fn parse_supports_condition_from_component_values<E>(
    values: &[ComponentValue],
    evaluate_feature: &E,
) -> Option<Expression>
where
    E: Fn(SupportsFeatureKind, &[u16]) -> bool,
{
    let mut stream = TokenStream::new(values);
    let expression = parse_boolean_expression(&mut stream, MatchResult::False, &|stream| {
        parse_supports_feature(stream, evaluate_feature)
    })?;
    stream.discard_whitespace();
    (!stream.has_next_token()).then_some(expression)
}

pub(crate) fn parse_supports_condition<'a, E>(
    source: impl Into<TokenizerInput<'a>>,
    evaluate_feature: &E,
) -> Option<Expression>
where
    E: Fn(SupportsFeatureKind, &[u16]) -> bool,
{
    let values = components_from_source(source)?;
    parse_supports_condition_from_component_values(&values, evaluate_feature)
}

pub(crate) fn parse_supports_declaration_from_component_values<E>(
    values: &[ComponentValue],
    evaluate_feature: &E,
) -> Option<Expression>
where
    E: Fn(SupportsFeatureKind, &[u16]) -> bool,
{
    let trimmed = trim_whitespace(values);
    if !looks_like_supports_declaration(trimmed) || !contains_only_any_value(values) {
        return None;
    }
    let text = source_text(values);
    let matches = evaluate_feature(SupportsFeatureKind::Declaration, text.units());
    Some(Expression::SupportsFeature(SupportsFeature::Declaration {
        text,
        matches,
    }))
}

fn parse_supports_declaration_from_source<'a, E>(
    source: impl Into<TokenizerInput<'a>>,
    evaluate_feature: &E,
) -> Option<Expression>
where
    E: Fn(SupportsFeatureKind, &[u16]) -> bool,
{
    let values = components_from_source(source)?;
    parse_supports_declaration_from_component_values(&values, evaluate_feature)
}

fn parse_style_range_value(values: &[ComponentValue]) -> Option<StyleRangeValue> {
    let values = trim_whitespace(values);
    if values.is_empty() || !contains_only_declaration_value(values) {
        return None;
    }
    if let [value] = values
        && let Some(name) = value.ident_string()
        && name.len() > 2
        && name.starts_with(&[u16::from(b'-'), u16::from(b'-')])
    {
        return Some(StyleRangeValue::Property(name.clone()));
    }
    Some(StyleRangeValue::Components(values.to_vec()))
}

fn parse_style_feature<R>(stream: &mut TokenStream<'_>, resolve_feature: &R) -> Option<Expression>
where
    R: Fn(QueryKind, &[u16]) -> Option<(u8, bool)>,
{
    // https://drafts.csswg.org/css-conditional-5/#typedef-style-query
    // NB: A bare feature must fill the entire style query or parenthesized
    //     group. A feature after a logical operator needs its own parentheses.
    if !trim_whitespace(&stream.values[..stream.position]).is_empty() {
        return None;
    }
    let original_values = &stream.values[stream.position..];
    let values = trim_whitespace(original_values);
    if values.is_empty() {
        return None;
    }
    // NB: After a property name and colon, comparison operators are part
    //     of the declaration value, even at the top level.
    if let Some(colon) = values.iter().position(ComponentValue::is_colon) {
        let name = single_ident(&values[..colon])?;
        if resolve_feature(QueryKind::Style, name.as_ref()).is_none() {
            stream.position = stream.values.len();
            return Some(Expression::GeneralEnclosedValues {
                text: source_text(original_values),
                result: MatchResult::Unknown,
            });
        }
        let value = strip_important(&values[colon + 1..]);
        if !contains_only_declaration_value(value) {
            return None;
        }
        stream.position = stream.values.len();
        return Some(Expression::StyleFeature(Box::new(StyleFeature::Plain {
            name,
            value: value.to_vec(),
            original_source: original_source(original_values),
            original_value_source: original_source(value),
        })));
    }

    let comparisons = values
        .iter()
        .enumerate()
        .filter_map(|(index, value)| {
            if !value.is_delim(b'<') && !value.is_delim(b'>') && !value.is_delim(b'=') {
                return None;
            }
            let mut comparison_stream = TokenStream::new(&values[index..]);
            parse_feature_comparison(&mut comparison_stream)
                .map(|comparison| (index, comparison, comparison_stream.position))
        })
        .collect::<Vec<_>>();
    if let Some((first_index, left_comparison, consumed)) = comparisons.first().copied() {
        let left = parse_style_range_value(&values[..first_index])?;
        let middle_start = first_index + consumed;
        if let Some((second_index, right_comparison, second_consumed)) =
            comparisons.iter().copied().find(|(index, _, _)| *index >= middle_start)
        {
            if !comparisons_match(left_comparison, right_comparison) || left_comparison == FeatureComparison::Equal {
                return None;
            }
            let middle = parse_style_range_value(&values[middle_start..second_index])?;
            let right = parse_style_range_value(&values[second_index + second_consumed..])?;
            stream.position = stream.values.len();
            return Some(Expression::StyleFeature(Box::new(StyleFeature::Range {
                left,
                left_comparison,
                middle,
                right: Some((right_comparison, right)),
            })));
        }
        let middle = parse_style_range_value(&values[middle_start..])?;
        stream.position = stream.values.len();
        return Some(Expression::StyleFeature(Box::new(StyleFeature::Range {
            left,
            left_comparison,
            middle,
            right: None,
        })));
    }

    let name = single_ident(values)?;
    if resolve_feature(QueryKind::Style, name.as_ref()).is_none() {
        stream.position = stream.values.len();
        return Some(Expression::GeneralEnclosedValues {
            text: source_text(original_values),
            result: MatchResult::Unknown,
        });
    }
    stream.position = stream.values.len();
    Some(Expression::StyleFeature(Box::new(StyleFeature::Boolean(name))))
}

/// A `<style-range>` as `style()` parses it, or `None` where the values are not one.
pub fn parse_style_range(values: &[ComponentValue]) -> Option<StyleFeature> {
    let mut stream = TokenStream::new(values);
    match parse_style_feature(&mut stream, &resolve_query_feature)? {
        Expression::StyleFeature(feature) if matches!(*feature, StyleFeature::Range { .. }) => Some(*feature),
        _ => None,
    }
}

fn parse_container_feature<R>(stream: &mut TokenStream<'_>, resolve_feature: &R) -> Option<Expression>
where
    R: Fn(QueryKind, &[u16]) -> Option<(u8, bool)>,
{
    let mut transaction = stream.begin_transaction();
    transaction.discard_whitespace();
    let first = transaction.next_token();
    if let Some(values) = parenthesized_values(first) {
        transaction.discard_a_token();
        let mut inner = TokenStream::new(values);
        let feature = parse_query_feature(&mut inner, QueryKind::Size, resolve_feature)?;
        inner.discard_whitespace();
        if inner.has_next_token() {
            return None;
        }
        transaction.commit();
        return Some(Expression::QueryFeature(feature));
    }
    if let Some((name, values)) = first.function()
        && equals_ascii_case_insensitive(name, b"style")
    {
        transaction.discard_a_token();
        let mut inner = TokenStream::new(values);
        let parsed_expression = parse_boolean_expression(&mut inner, MatchResult::Unknown, &|stream| {
            parse_style_feature(stream, resolve_feature)
        });
        inner.discard_whitespace();
        let expression = parsed_expression.filter(|_| !inner.has_next_token()).or_else(|| {
            (!trim_whitespace(values).is_empty() && contains_only_any_value(values)).then_some(
                Expression::GeneralEnclosedValues {
                    text: source_text(values),
                    result: MatchResult::Unknown,
                },
            )
        })?;
        transaction.commit();
        return Some(Expression::StyleFunction(Box::new(expression)));
    }
    if let Some((name, values)) = first.function()
        && equals_ascii_case_insensitive(name, b"scroll-state")
    {
        // A scroll-state() whose query does not parse is left to the caller, which keeps it as
        // <general-enclosed> with its original text.
        let mut inner = TokenStream::new(values);
        let expression = parse_boolean_expression(&mut inner, MatchResult::Unknown, &|stream| {
            parse_scroll_state_feature(stream, resolve_feature)
        })?;
        inner.discard_whitespace();
        if inner.has_next_token() {
            return None;
        }
        transaction.discard_a_token();
        transaction.commit();
        return Some(Expression::ScrollStateFunction(Box::new(expression)));
    }
    None
}

// https://drafts.csswg.org/css-conditional-5/#typedef-scroll-state-feature
fn scroll_state_feature_accepts_keyword(id: u8, keyword: u16) -> bool {
    use crate::css::css_enums::keyword;
    let is_edge = matches!(
        keyword,
        keyword::NONE
            | keyword::TOP
            | keyword::RIGHT
            | keyword::BOTTOM
            | keyword::LEFT
            | keyword::BLOCK_START
            | keyword::INLINE_START
            | keyword::BLOCK_END
            | keyword::INLINE_END
    );
    let is_axis = matches!(keyword, keyword::X | keyword::Y | keyword::BLOCK | keyword::INLINE);
    match id {
        SCROLL_STATE_FEATURE_STUCK => is_edge,
        SCROLL_STATE_FEATURE_SCROLLABLE | SCROLL_STATE_FEATURE_SCROLLED => is_edge || is_axis,
        SCROLL_STATE_FEATURE_SNAPPED => is_axis || matches!(keyword, keyword::NONE | keyword::BOTH),
        _ => false,
    }
}

fn scroll_state_feature_value_keyword(id: u8, value: &QueryFeatureValue) -> Option<u16> {
    let keyword = value.keyword?;
    scroll_state_feature_accepts_keyword(id, keyword).then_some(keyword)
}

fn parse_scroll_state_feature<R>(stream: &mut TokenStream<'_>, resolve_feature: &R) -> Option<Expression>
where
    R: Fn(QueryKind, &[u16]) -> Option<(u8, bool)>,
{
    let mut transaction = stream.begin_transaction();
    let feature = parse_query_feature(&mut transaction, QueryKind::ScrollState, resolve_feature)?;
    match &feature {
        QueryFeature::Boolean { .. } => {}
        QueryFeature::Plain {
            id,
            name_type: FeatureNameType::Normal,
            value,
        } => {
            scroll_state_feature_value_keyword(*id, value)?;
        }
        QueryFeature::Plain { .. } | QueryFeature::Range { .. } => return None,
    }
    transaction.commit();
    Some(Expression::QueryFeature(feature))
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ContainerCondition {
    pub name: Option<ParserString>,
    pub query: Option<Expression>,
}

fn parse_container_condition<R>(values: &[ComponentValue], resolve_feature: &R) -> Option<ContainerCondition>
where
    R: Fn(QueryKind, &[u16]) -> Option<(u8, bool)>,
{
    let mut stream = TokenStream::new(values);
    stream.discard_whitespace();
    let name = stream.next_token().ident().and_then(|name| {
        is_valid_custom_ident(name, &["none", "and", "not", "or"])
            .then(|| ParserString::from(name.to_vec().into_boxed_slice()))
    });
    if name.is_some() {
        stream.discard_a_token();
        stream.discard_whitespace();
    }
    let query = if stream.has_next_token() {
        Some(parse_boolean_expression(
            &mut stream,
            MatchResult::Unknown,
            &|stream| parse_container_feature(stream, resolve_feature),
        )?)
    } else {
        None
    };
    stream.discard_whitespace();
    if stream.has_next_token() || name.is_none() && query.is_none() {
        return None;
    }
    Some(ContainerCondition { name, query })
}

pub(crate) fn parse_container_condition_list_from_component_values<R>(
    values: &[ComponentValue],
    resolve_feature: &R,
) -> Option<Vec<ContainerCondition>>
where
    R: Fn(QueryKind, &[u16]) -> Option<(u8, bool)>,
{
    if trim_whitespace(values).is_empty() {
        return None;
    }
    let mut result = Vec::new();
    let mut start = 0;
    for index in 0..=values.len() {
        if index == values.len() || values[index].is_comma() {
            result.push(parse_container_condition(&values[start..index], resolve_feature)?);
            start = index + 1;
        }
    }
    Some(result)
}

#[cfg(test)]
fn parse_container_condition_list<'a, R>(
    source: impl Into<TokenizerInput<'a>>,
    resolve_feature: &R,
) -> Option<Vec<ContainerCondition>>
where
    R: Fn(QueryKind, &[u16]) -> Option<(u8, bool)>,
{
    let values = components_from_source(source)?;
    parse_container_condition_list_from_component_values(&values, resolve_feature)
}

#[derive(Clone, Debug, PartialEq)]
enum QueryTree {
    MediaQuery(MediaQuery),
    Expression { expression: Expression, kind: QueryKind },
}

#[derive(Clone)]
pub struct FfiQueryHandle {
    tree: QueryTree,
}

impl FfiQueryHandle {
    /// Constructs a static boolean media feature query handle such as `(scripting)` or
    /// `(inverted-colors)`.
    pub const fn new_static_boolean_media_feature(feature_id: u8) -> Self {
        Self {
            tree: QueryTree::MediaQuery(MediaQuery {
                modifier: None,
                media_type: None,
                condition: Some(Expression::QueryFeature(QueryFeature::Boolean { id: feature_id })),
                valid: true,
            }),
        }
    }

    /// If this query is a simple non-negated boolean media feature `(feature)`, returns its feature ID.
    pub fn boolean_media_feature_id(&self) -> Option<u8> {
        match &self.tree {
            QueryTree::MediaQuery(MediaQuery {
                modifier: None,
                media_type: None,
                condition: Some(Expression::QueryFeature(QueryFeature::Boolean { id })),
                valid: true,
            }) => Some(*id),
            _ => None,
        }
    }

    /// Which first available fonts a container query's size features hold lengths relative to a
    /// metric of: the container's, through an `ex`, `cap`, `ch` or `lh`, and the document element's,
    /// through their root-relative forms.
    pub fn container_query_font_metric_reads(&self) -> crate::css::style_compute::FontMetricReads {
        // NB: A length can sit inside a value of any type a feature takes, a calculated ratio's, e.g.
        fn read_value(value: &QueryFeatureValue, reads: &mut crate::css::style_compute::FontMetricReads) {
            for kind in [
                FeatureValueParse::Integer,
                FeatureValueParse::Length,
                FeatureValueParse::Number,
                FeatureValueParse::Ratio,
                FeatureValueParse::Resolution,
            ] {
                if let Some(value) = value.parsed_in(kind, FeatureValueQuery::ContainerSize) {
                    let dependencies = crate::css::style_compute::collect_external_value_dependencies(value);
                    reads.own |= dependencies.font_metric_relative_length;
                    reads.root |= dependencies.root_font_reads == crate::css::style_compute::RootFontReads::Metrics;
                }
            }
        }
        fn read(expression: &Expression, reads: &mut crate::css::style_compute::FontMetricReads) {
            match expression {
                Expression::Not(child)
                | Expression::InParens(child)
                | Expression::StyleFunction(child)
                | Expression::ScrollStateFunction(child) => read(child, reads),
                Expression::And(children) | Expression::Or(children) => {
                    children.iter().for_each(|child| read(child, reads));
                }
                Expression::QueryFeature(QueryFeature::Plain { value, .. }) => read_value(value, reads),
                Expression::QueryFeature(QueryFeature::Range { left, right, .. }) => {
                    if let Some(left) = left {
                        read_value(&left.0, reads);
                    }
                    if let Some(right) = right {
                        read_value(&right.1, reads);
                    }
                }
                _ => {}
            }
        }
        let mut reads = crate::css::style_compute::FontMetricReads::default();
        if let QueryTree::Expression { expression, .. } = &self.tree {
            read(expression, &mut reads);
        }
        reads
    }

    /// Visits the value components of each `style()` feature of a container query.
    pub fn for_each_style_feature_value(&self, visit: &mut impl FnMut(&[ComponentValue])) {
        fn walk(expression: &Expression, visit: &mut impl FnMut(&[ComponentValue])) {
            match expression {
                Expression::Not(child)
                | Expression::InParens(child)
                | Expression::StyleFunction(child)
                | Expression::ScrollStateFunction(child) => walk(child, visit),
                Expression::And(children) | Expression::Or(children) => {
                    children.iter().for_each(|child| walk(child, visit));
                }
                Expression::StyleFeature(feature) => match &**feature {
                    StyleFeature::Boolean(_) => {}
                    StyleFeature::Plain { value, .. } => visit(value),
                    StyleFeature::Range {
                        left, middle, right, ..
                    } => {
                        for value in [Some(left), Some(middle), right.as_ref().map(|(_, value)| value)]
                            .into_iter()
                            .flatten()
                        {
                            if let StyleRangeValue::Components(values) = value {
                                visit(values);
                            }
                        }
                    }
                },
                _ => {}
            }
        }
        if let QueryTree::Expression { expression, .. } = &self.tree {
            walk(expression, visit);
        }
    }

    pub fn container_requirements(&self) -> u8 {
        let QueryTree::Expression {
            expression,
            kind: QueryKind::Size,
        } = &self.tree
        else {
            return CONTAINER_QUERY_HAS_UNKNOWN_FEATURE;
        };
        container_requirements(expression)
    }

    pub fn matches_dark_color_scheme(&self, environment: MediaEnvironment<'_>) -> bool {
        use crate::css::css_enums::keyword;

        fn matches_dark(condition: &Expression, environment: MediaEnvironment<'_>) -> bool {
            match condition {
                Expression::QueryFeature(QueryFeature::Plain { id, value, .. }) => {
                    usize::from(*id) == media_feature_id::PREFERS_COLOR_SCHEME && value.keyword == Some(keyword::DARK)
                }
                Expression::InParens(inner) => matches_dark(inner, environment),
                Expression::And(children) => children.iter().any(|child| matches_dark(child, environment)),
                Expression::Or(children) => children.iter().any(|child| {
                    matches_dark(child, environment)
                        && evaluate_media_expression(child, environment) == MatchResult::True
                }),
                _ => false,
            }
        }

        matches!(&self.tree, QueryTree::MediaQuery(query)
            if query.modifier != Some(MediaQueryModifier::Not) && query.condition.as_ref().is_some_and(|condition| matches_dark(condition, environment)))
    }

    pub fn matches_media(&self, environment: MediaEnvironment<'_>) -> bool {
        let QueryTree::MediaQuery(query) = &self.tree else {
            return false;
        };
        evaluate_media_query(query, environment) == MatchResult::True
    }

    pub(crate) fn evaluate_supports(&self) -> Option<MatchResult> {
        let QueryTree::Expression {
            expression,
            kind: QueryKind::Supports,
        } = &self.tree
        else {
            return None;
        };
        Some(evaluate_supports_expression(expression))
    }

    pub fn media_text(&self) -> Vec<u16> {
        let QueryTree::MediaQuery(query) = &self.tree else {
            unreachable!();
        };
        serialize_media_query(query)
    }
}

impl MediaQuery {
    fn detach(&mut self, detacher: &mut TextDetacher) {
        if let Some(condition) = &mut self.condition {
            condition.detach(detacher);
        }
    }
}

impl Expression {
    /// Detaches every component value and string the expression keeps (see `ComponentValue::detach`).
    fn detach(&mut self, detacher: &mut TextDetacher) {
        match self {
            Self::Not(expression)
            | Self::InParens(expression)
            | Self::StyleFunction(expression)
            | Self::ScrollStateFunction(expression) => expression.detach(detacher),
            Self::And(expressions) | Self::Or(expressions) => expressions
                .iter_mut()
                .for_each(|expression| expression.detach(detacher)),
            Self::GeneralEnclosed { .. } | Self::GeneralEnclosedValues { .. } => {}
            // NB: A query feature's value holds its own text.
            Self::QueryFeature(_) => {}
            Self::SupportsFeature(feature) => feature.detach(detacher),
            Self::StyleFeature(feature) => feature.detach(detacher),
        }
    }
}

impl SupportsFeature {
    fn detach(&mut self, detacher: &mut TextDetacher) {
        match self {
            Self::Declaration { .. } | Self::Selector { .. } => {}
            Self::FontTech { name, .. }
            | Self::FontFormat { name, .. }
            | Self::AtRule { name, .. }
            | Self::Env { name, .. } => name.detach(detacher),
        }
    }
}

impl StyleRangeValue {
    fn detach(&mut self, detacher: &mut TextDetacher) {
        match self {
            Self::Property(name) => name.detach(detacher),
            Self::Components(components) => components.iter_mut().for_each(|value| value.detach(detacher)),
        }
    }
}

impl StyleFeature {
    fn detach(&mut self, detacher: &mut TextDetacher) {
        match self {
            Self::Boolean(name) => name.detach(detacher),
            Self::Plain {
                name,
                value,
                original_source,
                original_value_source,
            } => {
                name.detach(detacher);
                value.iter_mut().for_each(|value| value.detach(detacher));
                original_source.detach(detacher);
                original_value_source.detach(detacher);
            }
            Self::Range {
                left, middle, right, ..
            } => {
                left.detach(detacher);
                middle.detach(detacher);
                if let Some((_, right)) = right {
                    right.detach(detacher);
                }
            }
        }
    }
}

// NB: A query outlives the parse of its sheet, so its handle detaches it from the sheet's text.
pub(crate) fn media_query_handle_owned(mut query: MediaQuery) -> FfiQueryHandle {
    TextDetacher::detach(|detacher| query.detach(detacher));
    FfiQueryHandle {
        tree: QueryTree::MediaQuery(query),
    }
}

pub(crate) fn expression_query_handle(mut expression: Expression, kind: QueryKind) -> Arc<FfiQueryHandle> {
    TextDetacher::detach(|detacher| expression.detach(detacher));
    Arc::new(FfiQueryHandle {
        tree: QueryTree::Expression { expression, kind },
    })
}

fn push_utf16(sink: &mut TextSink, value: &[u16]) {
    for &unit in value {
        sink.push_code_unit(unit);
    }
}

fn serialize_query_feature_value(sink: &mut TextSink, value: &QueryFeatureValue, id: u8, kind: QueryKind) {
    let parsed = if kind == QueryKind::Media {
        let metadata = &MEDIA_FEATURES[usize::from(id)];
        if let Some(keyword) = value.keyword
            && metadata.accepted_keywords.contains(&keyword)
        {
            sink.push_ascii(crate::css::css_enums::keyword::NAMES[usize::from(keyword)]);
            return;
        }
        value.parsed_media_numeric_value(metadata.accepted_value_types)
    } else if kind == QueryKind::Size {
        match id {
            0 => value.parsed_in(FeatureValueParse::Ratio, FeatureValueQuery::ContainerSize),
            1 | 2 | 3 | 5 => value.parsed_in(FeatureValueParse::Length, FeatureValueQuery::ContainerSize),
            _ => None,
        }
    } else {
        None
    };
    if let Some(parsed) = parsed {
        // INTEROP: Chromium and WebKit preserve a unitless zero in a length query.
        if matches!(parsed, StyleValueData::Length { value: 0.0, .. })
            && let [component] = value.components().as_slice()
            && matches!(component.kind, ComponentKind::Token(ParserTokenKind::Number { .. }))
        {
            sink.push_ascii("0");
            return;
        }
        push_utf16(sink, &crate::css::serialize::serialize_style_value_to_utf16(parsed));
        return;
    }
    let value_components = value.components();
    let serialized = serialize_component_values_to_utf16(&value_components, ComponentSerializationMode::Normalized);
    push_utf16(sink, &serialized);
}

fn feature_comparison_text(comparison: FeatureComparison) -> &'static str {
    match comparison {
        FeatureComparison::Equal => "=",
        FeatureComparison::LessThan => "<",
        FeatureComparison::LessThanOrEqual => "<=",
        FeatureComparison::GreaterThan => ">",
        FeatureComparison::GreaterThanOrEqual => ">=",
    }
}

fn serialize_query_feature(sink: &mut TextSink, feature: &QueryFeature, kind: QueryKind) {
    let id = match feature {
        QueryFeature::Boolean { id } | QueryFeature::Plain { id, .. } | QueryFeature::Range { id, .. } => *id,
    };
    let name = match kind {
        QueryKind::Media => MEDIA_FEATURES[usize::from(id)].name,
        QueryKind::Size => SIZE_FEATURES[usize::from(id)].name,
        QueryKind::ScrollState => SCROLL_STATE_FEATURES[usize::from(id)].name,
        QueryKind::Supports | QueryKind::Style => unreachable!("this query kind does not use query features"),
    };

    // A scroll-state feature is not parenthesized by itself: scroll-state(stuck: top) holds a bare
    // feature, and a parenthesized one was parsed as an expression in parens.
    if kind == QueryKind::ScrollState {
        sink.push_ascii(name);
        if let QueryFeature::Plain { value, .. } = feature
            && let [component] = value.components().as_slice()
            && let Some(ident) = component.ident()
        {
            // The value is a keyword, which serializes in lowercase.
            sink.push_ascii(": ");
            for &unit in ident {
                sink.push_code_unit(if (u16::from(b'A')..=u16::from(b'Z')).contains(&unit) {
                    unit + 0x20
                } else {
                    unit
                });
            }
        }
        return;
    }

    sink.push_ascii("(");
    match feature {
        QueryFeature::Boolean { .. } => sink.push_ascii(name),
        QueryFeature::Plain { name_type, value, .. } => {
            let name = if name == "-webkit-device-pixel-ratio" {
                sink.push_ascii("-webkit-");
                "device-pixel-ratio"
            } else {
                name
            };
            match name_type {
                FeatureNameType::Normal => {}
                FeatureNameType::Min => sink.push_ascii("min-"),
                FeatureNameType::Max => sink.push_ascii("max-"),
            }
            sink.push_ascii(name);
            sink.push_ascii(": ");
            serialize_query_feature_value(sink, value, id, kind);
        }
        QueryFeature::Range { left, right, .. } => {
            if let Some((value, comparison)) = left.as_deref() {
                serialize_query_feature_value(sink, value, id, kind);
                sink.push_ascii(" ");
                sink.push_ascii(feature_comparison_text(*comparison));
                sink.push_ascii(" ");
            }
            sink.push_ascii(name);
            if let Some((comparison, value)) = right.as_deref() {
                sink.push_ascii(" ");
                sink.push_ascii(feature_comparison_text(*comparison));
                sink.push_ascii(" ");
                serialize_query_feature_value(sink, value, id, kind);
            }
        }
    }
    sink.push_ascii(")");
}

fn serialize_style_property_name(sink: &mut TextSink, name: &[u16]) {
    if name.starts_with(&[u16::from(b'-'), u16::from(b'-')]) {
        serialize_an_identifier(sink, &StringUnits::Utf16(name));
        return;
    }
    let lowercase = name
        .iter()
        .map(|unit| {
            if *unit >= u16::from(b'A') && *unit <= u16::from(b'Z') {
                *unit + u16::from(b'a' - b'A')
            } else {
                *unit
            }
        })
        .collect::<Vec<_>>();
    serialize_an_identifier(sink, &StringUnits::Utf16(&lowercase));
}

fn serialize_style_range_value(sink: &mut TextSink, value: &StyleRangeValue) {
    match value {
        StyleRangeValue::Property(name) => serialize_style_property_name(sink, name),
        StyleRangeValue::Components(components) => push_utf16(
            sink,
            &serialize_component_values_to_utf16(components, ComponentSerializationMode::Normalized),
        ),
    }
}

fn serialize_expression(sink: &mut TextSink, expression: &Expression, kind: QueryKind) {
    match expression {
        Expression::Not(child) => {
            sink.push_ascii("not ");
            serialize_expression(sink, child, kind);
        }
        Expression::And(children) | Expression::Or(children) => {
            let separator = if matches!(expression, Expression::And(_)) {
                " and "
            } else {
                " or "
            };
            for (index, child) in children.iter().enumerate() {
                if index != 0 {
                    sink.push_ascii(separator);
                }
                serialize_expression(sink, child, kind);
            }
        }
        Expression::InParens(child) => {
            sink.push_ascii("(");
            serialize_expression(sink, child, kind);
            sink.push_ascii(")");
        }
        Expression::GeneralEnclosed { text, .. } | Expression::GeneralEnclosedValues { text, .. } => {
            push_utf16(sink, text.units());
        }
        Expression::QueryFeature(feature) => serialize_query_feature(sink, feature, kind),
        Expression::SupportsFeature(feature) => match feature {
            SupportsFeature::Declaration { text, .. } => push_utf16(sink, text.units()),
            SupportsFeature::Selector { text, .. } => {
                sink.push_ascii("selector(");
                push_utf16(sink, text.units());
                sink.push_ascii(")");
            }
            SupportsFeature::FontTech { name, .. } => {
                sink.push_ascii("font-tech(");
                push_utf16(sink, name);
                sink.push_ascii(")");
            }
            SupportsFeature::FontFormat { name, .. } => {
                sink.push_ascii("font-format(");
                push_utf16(sink, name);
                sink.push_ascii(")");
            }
            SupportsFeature::AtRule { name, .. } => {
                sink.push_ascii("at-rule(@");
                serialize_an_identifier(sink, &StringUnits::Utf16(name));
                sink.push_ascii(")");
            }
            SupportsFeature::Env { name, .. } => {
                sink.push_ascii("env(");
                serialize_an_identifier(sink, &StringUnits::Utf16(name));
                sink.push_ascii(")");
            }
        },
        Expression::StyleFunction(child) => {
            sink.push_ascii("style(");
            serialize_expression(sink, child, QueryKind::Style);
            sink.push_ascii(")");
        }
        Expression::ScrollStateFunction(child) => {
            sink.push_ascii("scroll-state(");
            serialize_expression(sink, child, QueryKind::ScrollState);
            sink.push_ascii(")");
        }
        Expression::StyleFeature(feature) => match &**feature {
            StyleFeature::Boolean(name) => serialize_style_property_name(sink, name),
            StyleFeature::Plain {
                name,
                original_value_source,
                ..
            } => {
                serialize_style_property_name(sink, name);
                sink.push_ascii(": ");
                push_utf16(sink, original_value_source);
            }
            StyleFeature::Range {
                left,
                left_comparison,
                middle,
                right,
            } => {
                serialize_style_range_value(sink, left);
                sink.push_ascii(" ");
                sink.push_ascii(feature_comparison_text(*left_comparison));
                sink.push_ascii(" ");
                serialize_style_range_value(sink, middle);
                if let Some((comparison, right)) = right {
                    sink.push_ascii(" ");
                    sink.push_ascii(feature_comparison_text(*comparison));
                    sink.push_ascii(" ");
                    serialize_style_range_value(sink, right);
                }
            }
        },
    }
}

fn serialize_media_query(query: &MediaQuery) -> Vec<u16> {
    let mut sink = TextSink::new();
    // INTEROP: All major browsers preserve the "only" modifier and its media type.
    match query.modifier {
        Some(MediaQueryModifier::Not) => sink.push_ascii("not "),
        Some(MediaQueryModifier::Only) => sink.push_ascii("only "),
        None => {}
    }

    let media_type_is_all = query
        .media_type
        .as_ref()
        .is_none_or(|media_type| equals_ascii_case_insensitive(media_type.units(), b"all"));
    if query.modifier.is_some() || !media_type_is_all || query.condition.is_none() {
        let media_type = query.media_type.as_ref().map(CssString::units).unwrap_or(&[]);
        if equals_ascii_case_insensitive(media_type, b"all") {
            sink.push_ascii("all");
        } else if equals_ascii_case_insensitive(media_type, b"print") {
            sink.push_ascii("print");
        } else if equals_ascii_case_insensitive(media_type, b"screen") {
            sink.push_ascii("screen");
        } else {
            let lowercase = media_type
                .iter()
                .map(|unit| {
                    if *unit >= u16::from(b'A') && *unit <= u16::from(b'Z') {
                        *unit + u16::from(b'a' - b'A')
                    } else {
                        *unit
                    }
                })
                .collect::<Vec<_>>();
            serialize_an_identifier(&mut sink, &StringUnits::Utf16(&lowercase));
        }
        if query.condition.is_some() {
            sink.push_ascii(" and ");
        }
    }

    if let Some(condition) = &query.condition {
        serialize_expression(&mut sink, condition, QueryKind::Media);
    }
    sink.into_utf16()
}

#[derive(Debug, PartialEq)]
pub(crate) enum ResolvedFeatureValue {
    Ident(u16),
    Integer(i32),
    Number(f64),
    Length(f64),
    Ratio { numerator: f64, denominator: f64 },
    Resolution(f64),
    Unknown,
}

fn media_value_parse_context<'a>(value_context: &'a FfiValueParsingContext<'a>) -> ParseContext<'a> {
    ParseContext {
        in_quirks_mode: false,
        is_svg_presentation_attribute: false,
        is_substituted_value: false,
        contains_attr_tainted_values: false,
        is_ua_style_sheet: false,
        value_contexts: ak::Span::new(std::slice::from_ref(value_context)),
        declared_namespaces: None,
        document_url: ak::Span::default(),
        document_base_url: ak::Span::default(),
        viewport_size: None,
        random_function_index: None,
    }
}

fn parse_one_value_from_stream(
    components: &[ComponentValue],
    parse: impl FnOnce(&mut TokenStream<'_>) -> Option<StyleValueData>,
) -> Option<StyleValueData> {
    let mut stream = TokenStream::new(components);
    let value = parse(&mut stream)?;
    stream.discard_whitespace();
    (!stream.has_next_token()).then_some(value)
}

/// `value` with the tree-counting functions in it resolved, where it holds any. None where it holds one that the query
/// has no count for.
fn with_tree_counting_resolved<'a>(
    value: &'a StyleValueData,
    length_context: Option<&FfiLengthResolutionContext>,
    tree_counting: Option<TreeCounting<'_>>,
) -> Option<std::borrow::Cow<'a, StyleValueData>> {
    use std::borrow::Cow;
    match value {
        StyleValueData::TreeCountingFunction { function, .. } => {
            let (sibling_count, sibling_index) = tree_counting?()?;
            let value = if *function == 0 { sibling_count } else { sibling_index };
            Some(Cow::Owned(StyleValueData::Number { value: value as f64 }))
        }
        StyleValueData::Calculated { .. }
            if crate::css::style_compute::collect_external_value_dependencies(value).uses_tree_counting_function =>
        {
            match crate::css::calc::absolutize_calculation_value(value, length_context?, tree_counting?(), &[])? {
                crate::css::calc::AbsolutizedCalculation::Value(resolved) => Some(Cow::Owned(resolved)),
                _ => None,
            }
        }
        _ => Some(Cow::Borrowed(value)),
    }
}

fn resolve_number(
    value: &StyleValueData,
    length_context: Option<&FfiLengthResolutionContext>,
    tree_counting: Option<TreeCounting<'_>>,
) -> Option<f64> {
    let value = with_tree_counting_resolved(value, length_context, tree_counting)?;
    let value = value.as_ref();
    match value {
        StyleValueData::Number { value } => Some(*value),
        StyleValueData::Calculated { .. } => length_context
            .and_then(|context| crate::css::calc::resolve_calculated_number_with_context(value, context))
            .or_else(|| crate::css::calc::resolve_calculated_number_without_context(value)),
        _ => None,
    }
}

fn resolve_parsed_media_feature_value(
    value: &StyleValueData,
    length_context: Option<&FfiLengthResolutionContext>,
    tree_counting: Option<TreeCounting<'_>>,
) -> Option<ResolvedFeatureValue> {
    let value = with_tree_counting_resolved(value, length_context, tree_counting)?;
    let value = value.as_ref();
    match value {
        StyleValueData::Integer { value } => Some(ResolvedFeatureValue::Integer(*value)),
        StyleValueData::Length { value, unit } => {
            let pixels = if let Some(context) = length_context {
                let result = crate::css::style_compute::absolutize_length(*value, usize::from(*unit), context);
                result.handled.then_some(result.px)?
            } else {
                crate::css::style_compute::absolute_length_to_px(*value, *unit)?
            };
            Some(ResolvedFeatureValue::Length(
                CssPixels::nearest_value_for(pixels).to_double(),
            ))
        }
        StyleValueData::Ratio(ratio_payload) => {
            let RatioPayload { numerator, denominator } = &**ratio_payload;
            Some(ResolvedFeatureValue::Ratio {
                numerator: resolve_number(numerator.data(), length_context, tree_counting)?,
                denominator: resolve_number(denominator.data(), length_context, tree_counting)?,
            })
        }
        StyleValueData::Resolution { value, unit } => {
            let value = crate::css::calc::CalcNumericValue::Resolution {
                value: *value,
                unit: *unit,
            }
            .to_canonical_number(crate::css::calc::LengthResolution::default());
            Some(ResolvedFeatureValue::Resolution(value))
        }
        StyleValueData::Calculated { .. } => {
            if let Some(value) = length_context
                .and_then(|context| crate::css::calc::resolve_calculated_integer_with_context(value, context))
                .or_else(|| crate::css::calc::resolve_calculated_integer_without_context(value))
            {
                return Some(ResolvedFeatureValue::Integer(value));
            }
            if let Some(context) = length_context
                && let Some(value) = crate::css::calc::resolve_calculated_length_with_context(value, context)
            {
                return Some(ResolvedFeatureValue::Length(
                    CssPixels::nearest_value_for(value).to_double(),
                ));
            }
            length_context
                .and_then(|context| crate::css::calc::resolve_calculated_resolution_with_context(value, context))
                .or_else(|| crate::css::calc::resolve_calculated_resolution_without_context(value))
                .map(ResolvedFeatureValue::Resolution)
        }
        _ => None,
    }
}

fn parse_feature_value_as(
    components: &[ComponentValue],
    kind: FeatureValueParse,
    query: FeatureValueQuery,
) -> Option<StyleValueData> {
    let components = trim_whitespace(components);
    let value_context = FfiValueParsingContext {
        kind: FfiValueParsingContextKind::Special,
        value: 2, // SpecialContext::MediaCondition
        secondary_value: 0,
        name: FfiUtf16View::default(),
    };
    let mut context = media_value_parse_context(&value_context);
    if query == FeatureValueQuery::ContainerSize {
        context.value_contexts = ak::Span::default();
    }
    let property = crate::css::property_metadata::property_id::CUSTOM;
    match kind {
        FeatureValueParse::Integer => parse_one_value_from_stream(components, |stream| {
            parse_integer_from_stream(&context, property, stream, NumericRange::INFINITE)
        }),
        FeatureValueParse::Length => parse_one_value_from_stream(components, |stream| {
            parse_length_from_stream(&context, property, stream, NumericRange::INFINITE)
        }),
        FeatureValueParse::Number => parse_one_value_from_stream(components, |stream| {
            parse_number_from_stream(&context, property, stream, NumericRange::INFINITE)
        }),
        FeatureValueParse::Ratio => {
            let values = components
                .iter()
                .filter(|value| !value.is_whitespace())
                .collect::<Vec<_>>();
            parse_ratio_value_with_context(&context, property, &values)
        }
        FeatureValueParse::Resolution => parse_one_value_from_stream(components, |stream| {
            parse_resolution_from_stream(&context, property, stream, NumericRange::INFINITE)
        }),
    }
}

/// Whether `number`, what a value parses to as a number, is calculated and resolves to zero, which a length feature takes
/// as `0px`.
fn feature_value_is_calculated_zero(
    number: Option<&StyleValueData>,
    length_context: Option<&FfiLengthResolutionContext>,
    tree_counting: Option<TreeCounting<'_>>,
) -> bool {
    number.is_some_and(|number| {
        matches!(number, StyleValueData::Calculated { .. })
            && resolve_number(number, length_context, tree_counting) == Some(0.0)
    })
}

fn parse_media_feature_value(
    id: u8,
    value: &QueryFeatureValue,
    length_context: Option<&FfiLengthResolutionContext>,
) -> ResolvedFeatureValue {
    let Some(metadata) = MEDIA_FEATURES.get(usize::from(id)) else {
        return ResolvedFeatureValue::Unknown;
    };
    if let Some(keyword) = value.keyword
        && metadata.accepted_keywords.contains(&keyword)
    {
        return ResolvedFeatureValue::Ident(keyword);
    }

    let types = metadata.accepted_value_types;
    if let Some(parsed) = value.parsed_media_numeric_value(types) {
        if types & MEDIA_FEATURE_VALUE_NUMBER != 0 {
            return resolve_number(parsed, length_context, None)
                .map(ResolvedFeatureValue::Number)
                .unwrap_or(ResolvedFeatureValue::Unknown);
        }
        return resolve_parsed_media_feature_value(parsed, length_context, None)
            .unwrap_or(ResolvedFeatureValue::Unknown);
    }
    if types & MEDIA_FEATURE_VALUE_LENGTH != 0
        && feature_value_is_calculated_zero(value.parsed_as(FeatureValueParse::Number), length_context, None)
    {
        return ResolvedFeatureValue::Length(0.0);
    }
    ResolvedFeatureValue::Unknown
}

fn parse_size_feature_value(
    id: u8,
    value: &QueryFeatureValue,
    length_context: Option<&FfiLengthResolutionContext>,
    tree_counting: TreeCounting<'_>,
) -> ResolvedFeatureValue {
    let parsed = |kind| value.parsed_in(kind, FeatureValueQuery::ContainerSize);
    let tree_counting = Some(tree_counting);
    let resolved = |value| {
        resolve_parsed_media_feature_value(value, length_context, tree_counting)
            .unwrap_or(ResolvedFeatureValue::Unknown)
    };
    if id == 4
        && let Some(keyword) = value.keyword
        && matches!(
            keyword,
            crate::css::css_enums::keyword::LANDSCAPE | crate::css::css_enums::keyword::PORTRAIT
        )
    {
        return ResolvedFeatureValue::Ident(keyword);
    }

    if matches!(id, 1 | 2 | 3 | 5) {
        if let Some(value) = parsed(FeatureValueParse::Length).map(resolved) {
            return value;
        }
        if feature_value_is_calculated_zero(parsed(FeatureValueParse::Number), length_context, tree_counting) {
            return ResolvedFeatureValue::Length(0.0);
        }
    }
    if id == 0
        && let Some(value) = parsed(FeatureValueParse::Ratio).map(resolved)
    {
        return value;
    }
    ResolvedFeatureValue::Unknown
}

fn compare_feature_values(
    left: &ResolvedFeatureValue,
    comparison: FeatureComparison,
    right: &ResolvedFeatureValue,
) -> MatchResult {
    if matches!(left, ResolvedFeatureValue::Unknown) || matches!(right, ResolvedFeatureValue::Unknown) {
        return MatchResult::Unknown;
    }
    let comparison_matches = |ordering: Option<std::cmp::Ordering>| match comparison {
        FeatureComparison::Equal => ordering == Some(std::cmp::Ordering::Equal),
        FeatureComparison::LessThan => ordering == Some(std::cmp::Ordering::Less),
        FeatureComparison::LessThanOrEqual => {
            matches!(ordering, Some(std::cmp::Ordering::Less | std::cmp::Ordering::Equal))
        }
        FeatureComparison::GreaterThan => ordering == Some(std::cmp::Ordering::Greater),
        FeatureComparison::GreaterThanOrEqual => {
            matches!(ordering, Some(std::cmp::Ordering::Greater | std::cmp::Ordering::Equal))
        }
    };
    let matches = match (left, right) {
        (ResolvedFeatureValue::Ident(left), ResolvedFeatureValue::Ident(right)) => {
            comparison == FeatureComparison::Equal && left == right
        }
        (ResolvedFeatureValue::Integer(left), ResolvedFeatureValue::Integer(right)) => {
            comparison_matches(Some(left.cmp(right)))
        }
        (ResolvedFeatureValue::Number(left), ResolvedFeatureValue::Number(right))
        | (ResolvedFeatureValue::Length(left), ResolvedFeatureValue::Length(right))
        | (ResolvedFeatureValue::Resolution(left), ResolvedFeatureValue::Resolution(right)) => {
            comparison_matches(left.partial_cmp(right))
        }
        (
            ResolvedFeatureValue::Ratio {
                numerator: left_numerator,
                denominator: left_denominator,
            },
            ResolvedFeatureValue::Ratio {
                numerator: right_numerator,
                denominator: right_denominator,
            },
        ) => {
            // https://drafts.csswg.org/css-values-4/#ratios
            // "If two <ratio>s need to be compared, divide the first number by the second, and compare the results."
            // INTEROP: Earlier drafts of the spec had a 0/0 ratio behave as 1/0, and other engines still do, so it
            //          compares as infinite rather than as NaN, which would match nothing.
            let value = |numerator: f64, denominator: f64| {
                if numerator == 0.0 && denominator == 0.0 {
                    f64::INFINITY
                } else {
                    numerator / denominator
                }
            };
            comparison_matches(
                value(*left_numerator, *left_denominator).partial_cmp(&value(*right_numerator, *right_denominator)),
            )
        }
        _ => false,
    };
    if matches { MatchResult::True } else { MatchResult::False }
}

// https://drafts.csswg.org/mediaqueries-5/#dynamic-range
// "A user agent or underlying display device that matches high must also match the standard value."
fn environment_value_implies(
    id: u8,
    environment_value: &ResolvedFeatureValue,
    queried_value: &ResolvedFeatureValue,
) -> bool {
    let (ResolvedFeatureValue::Ident(environment_keyword), ResolvedFeatureValue::Ident(queried_keyword)) =
        (environment_value, queried_value)
    else {
        return false;
    };
    MEDIA_FEATURES[usize::from(id)]
        .implied_keywords
        .contains(&(*environment_keyword, *queried_keyword))
}

fn evaluate_query_feature(feature: &QueryFeature, environment: MediaEnvironment<'_>) -> MatchResult {
    let id = match feature {
        QueryFeature::Boolean { id } | QueryFeature::Plain { id, .. } | QueryFeature::Range { id, .. } => *id,
    };
    let Some((features, queried_value)) = environment
        .features
        .and_then(|features| Some((features, query_media_feature(features, usize::from(id))?)))
    else {
        return MatchResult::False;
    };
    let note_compared = |value: &ResolvedFeatureValue, value_reads_viewport| {
        if let Some(steady) = environment.steady_viewport {
            let kept = steady
                .get()
                .kept_to_answer(id, &queried_value, value, value_reads_viewport);
            steady.set(kept);
        }
    };
    let resolve = |value: &QueryFeatureValue| {
        let mut reads_viewport = false;
        let length_context = FfiLengthResolutionContext {
            resolved_viewport_relative_length: &raw mut reads_viewport,
            ..FfiLengthResolutionContext::outside_an_element(features.viewport)
        };
        let value = parse_media_feature_value(id, value, Some(&length_context));
        note_compared(&value, reads_viewport);
        value
    };
    // A feature with no value asks whether it is anything but zero.
    if matches!(feature, QueryFeature::Boolean { .. }) {
        note_compared(&ResolvedFeatureValue::Length(0.0), false);
    }
    match feature {
        QueryFeature::Boolean { .. } => match &queried_value {
            ResolvedFeatureValue::Integer(value) => {
                if *value != 0 {
                    MatchResult::True
                } else {
                    MatchResult::False
                }
            }
            ResolvedFeatureValue::Number(value)
            | ResolvedFeatureValue::Length(value)
            | ResolvedFeatureValue::Resolution(value) => {
                if *value != 0.0 {
                    MatchResult::True
                } else {
                    MatchResult::False
                }
            }
            ResolvedFeatureValue::Ratio { numerator, denominator } => {
                if numerator.is_finite() && *numerator != 0.0 && denominator.is_finite() && *denominator != 0.0 {
                    MatchResult::True
                } else {
                    MatchResult::False
                }
            }
            ResolvedFeatureValue::Ident(keyword) => {
                if MEDIA_FEATURES[usize::from(id)].false_keywords.contains(keyword) {
                    MatchResult::False
                } else {
                    MatchResult::True
                }
            }
            ResolvedFeatureValue::Unknown => MatchResult::False,
        },
        QueryFeature::Plain { name_type, value, .. } => {
            let value = resolve(value);
            match name_type {
                FeatureNameType::Normal => {
                    if environment_value_implies(id, &queried_value, &value) {
                        return MatchResult::True;
                    }
                    compare_feature_values(&value, FeatureComparison::Equal, &queried_value)
                }
                FeatureNameType::Min => {
                    compare_feature_values(&queried_value, FeatureComparison::GreaterThanOrEqual, &value)
                }
                FeatureNameType::Max => {
                    compare_feature_values(&queried_value, FeatureComparison::LessThanOrEqual, &value)
                }
            }
        }
        QueryFeature::Range { left, right, .. } => {
            if let Some((value, comparison)) = left.as_deref() {
                let result = compare_feature_values(&resolve(value), *comparison, &queried_value);
                if result != MatchResult::True {
                    return result;
                }
            }
            if let Some((comparison, value)) = right.as_deref() {
                let result = compare_feature_values(&queried_value, *comparison, &resolve(value));
                if result != MatchResult::True {
                    return result;
                }
            }
            MatchResult::True
        }
    }
}

fn evaluate_media_expression(expression: &Expression, environment: MediaEnvironment<'_>) -> MatchResult {
    match expression {
        Expression::Not(child) => match evaluate_media_expression(child, environment) {
            MatchResult::False => MatchResult::True,
            MatchResult::True => MatchResult::False,
            MatchResult::Unknown => MatchResult::Unknown,
        },
        Expression::And(children) => {
            let mut result = MatchResult::True;
            for child in children {
                match evaluate_media_expression(child, environment) {
                    MatchResult::False => return MatchResult::False,
                    MatchResult::Unknown => result = MatchResult::Unknown,
                    MatchResult::True => {}
                }
            }
            result
        }
        Expression::Or(children) => {
            let mut result = MatchResult::False;
            for child in children {
                match evaluate_media_expression(child, environment) {
                    MatchResult::True => return MatchResult::True,
                    MatchResult::Unknown => result = MatchResult::Unknown,
                    MatchResult::False => {}
                }
            }
            result
        }
        Expression::InParens(child) => evaluate_media_expression(child, environment),
        Expression::GeneralEnclosed { result, .. } | Expression::GeneralEnclosedValues { result, .. } => *result,
        Expression::QueryFeature(feature) => evaluate_query_feature(feature, environment),
        _ => MatchResult::Unknown,
    }
}

fn evaluate_supports_expression(expression: &Expression) -> MatchResult {
    match expression {
        Expression::Not(child) => match evaluate_supports_expression(child) {
            MatchResult::False => MatchResult::True,
            MatchResult::True => MatchResult::False,
            MatchResult::Unknown => MatchResult::Unknown,
        },
        Expression::And(children) => {
            let mut result = MatchResult::True;
            for child in children {
                match evaluate_supports_expression(child) {
                    MatchResult::False => return MatchResult::False,
                    MatchResult::Unknown => result = MatchResult::Unknown,
                    MatchResult::True => {}
                }
            }
            result
        }
        Expression::Or(children) => {
            let mut result = MatchResult::False;
            for child in children {
                match evaluate_supports_expression(child) {
                    MatchResult::True => return MatchResult::True,
                    MatchResult::Unknown => result = MatchResult::Unknown,
                    MatchResult::False => {}
                }
            }
            result
        }
        Expression::InParens(child) => evaluate_supports_expression(child),
        Expression::GeneralEnclosed { result, .. } | Expression::GeneralEnclosedValues { result, .. } => *result,
        Expression::SupportsFeature(feature) => {
            let matches = match feature {
                SupportsFeature::Declaration { matches, .. }
                | SupportsFeature::Selector { matches, .. }
                | SupportsFeature::FontTech { matches, .. }
                | SupportsFeature::FontFormat { matches, .. }
                | SupportsFeature::AtRule { matches, .. }
                | SupportsFeature::Env { matches, .. } => *matches,
            };
            if matches { MatchResult::True } else { MatchResult::False }
        }
        _ => MatchResult::Unknown,
    }
}

pub fn parse_and_evaluate_media_if_condition(
    source: &[u16],
    environment: &FfiMediaEnvironment<'_>,
) -> Option<MatchResult> {
    // NB: Try a standalone media feature first, then fall back to a full media condition.
    let expression = parse_media_feature_from_source(source, &resolve_query_feature).or_else(|| {
        let values = components_from_source(source)?;
        parse_media_condition(&values, &resolve_query_feature)
    })?;
    let environment = environment.borrow();
    Some(evaluate_media_expression(&expression, environment))
}

pub fn parse_and_evaluate_supports_if_condition(source: &[u16], context: &ParseContext<'_>) -> Option<MatchResult> {
    let declared_namespaces = declared_namespaces_from_context(context);
    let evaluate_feature =
        |kind: SupportsFeatureKind, value: &[u16]| supports_feature_matches(context, &declared_namespaces, kind, value);
    // NB: Try a supports declaration first, then fall back to a full supports condition.
    let expression = parse_supports_declaration_from_source(source, &evaluate_feature)
        .or_else(|| parse_supports_condition(source, &evaluate_feature))?;
    Some(evaluate_supports_expression(&expression))
}

pub const CONTAINER_QUERY_REQUIRES_WIDTH: u8 = 1 << 0;
pub const CONTAINER_QUERY_REQUIRES_HEIGHT: u8 = 1 << 1;
pub const CONTAINER_QUERY_REQUIRES_INLINE_SIZE: u8 = 1 << 2;
pub const CONTAINER_QUERY_REQUIRES_BLOCK_SIZE: u8 = 1 << 3;
pub const CONTAINER_QUERY_REQUIRES_STYLE: u8 = 1 << 4;
pub const CONTAINER_QUERY_REQUIRES_SCROLL_STATE: u8 = 1 << 5;
pub const CONTAINER_QUERY_HAS_UNKNOWN_FEATURE: u8 = 1 << 6;

fn container_requirements(expression: &Expression) -> u8 {
    container_requirements_in(expression, QueryKind::Size)
}

fn container_requirements_in(expression: &Expression, kind: QueryKind) -> u8 {
    match expression {
        Expression::Not(child) | Expression::InParens(child) => container_requirements_in(child, kind),
        Expression::StyleFunction(child) => container_requirements_in(child, kind) | CONTAINER_QUERY_REQUIRES_STYLE,
        Expression::ScrollStateFunction(child) => {
            container_requirements_in(child, QueryKind::ScrollState) | CONTAINER_QUERY_REQUIRES_SCROLL_STATE
        }
        Expression::And(children) | Expression::Or(children) => children.iter().fold(0, |requirements, child| {
            requirements | container_requirements_in(child, kind)
        }),
        Expression::GeneralEnclosed { .. } | Expression::GeneralEnclosedValues { .. } => {
            CONTAINER_QUERY_HAS_UNKNOWN_FEATURE
        }
        Expression::QueryFeature(_) if kind == QueryKind::ScrollState => CONTAINER_QUERY_REQUIRES_SCROLL_STATE,
        Expression::QueryFeature(feature) => {
            let id = match feature {
                QueryFeature::Boolean { id } | QueryFeature::Plain { id, .. } | QueryFeature::Range { id, .. } => *id,
            };
            match id {
                0 | 4 => CONTAINER_QUERY_REQUIRES_WIDTH | CONTAINER_QUERY_REQUIRES_HEIGHT,
                1 => CONTAINER_QUERY_REQUIRES_BLOCK_SIZE,
                2 => CONTAINER_QUERY_REQUIRES_HEIGHT,
                3 => CONTAINER_QUERY_REQUIRES_INLINE_SIZE,
                5 => CONTAINER_QUERY_REQUIRES_WIDTH,
                _ => CONTAINER_QUERY_HAS_UNKNOWN_FEATURE,
            }
        }
        Expression::StyleFeature(_) => CONTAINER_QUERY_REQUIRES_STYLE,
        _ => CONTAINER_QUERY_HAS_UNKNOWN_FEATURE,
    }
}

fn container_size_value(id: u8, facts: &ContainerFacts) -> Option<ResolvedFeatureValue> {
    if !facts.size_available {
        return None;
    }
    Some(match id {
        0 => ResolvedFeatureValue::Ratio {
            numerator: facts.width,
            denominator: facts.height,
        },
        1 => ResolvedFeatureValue::Length(if facts.inline_axis_horizontal {
            facts.height
        } else {
            facts.width
        }),
        2 => ResolvedFeatureValue::Length(facts.height),
        3 => ResolvedFeatureValue::Length(if facts.inline_axis_horizontal {
            facts.width
        } else {
            facts.height
        }),
        4 => ResolvedFeatureValue::Ident(if facts.height >= facts.width {
            crate::css::css_enums::keyword::PORTRAIT
        } else {
            crate::css::css_enums::keyword::LANDSCAPE
        }),
        5 => ResolvedFeatureValue::Length(facts.width),
        _ => return None,
    })
}

fn evaluate_container_size_feature(
    feature: &QueryFeature,
    facts: &ContainerFacts,
    length_context: Option<&FfiLengthResolutionContext>,
) -> MatchResult {
    let id = match feature {
        QueryFeature::Boolean { id } | QueryFeature::Plain { id, .. } | QueryFeature::Range { id, .. } => *id,
    };
    let Some(queried_value) = container_size_value(id, facts) else {
        return MatchResult::Unknown;
    };
    match feature {
        QueryFeature::Boolean { .. } => match &queried_value {
            ResolvedFeatureValue::Length(value) => {
                if *value != 0.0 {
                    MatchResult::True
                } else {
                    MatchResult::False
                }
            }
            ResolvedFeatureValue::Ratio { numerator, denominator } => {
                if numerator.is_finite() && *numerator != 0.0 && denominator.is_finite() && *denominator != 0.0 {
                    MatchResult::True
                } else {
                    MatchResult::False
                }
            }
            ResolvedFeatureValue::Ident(_) => MatchResult::True,
            _ => MatchResult::False,
        },
        QueryFeature::Plain { name_type, value, .. } => {
            let value = parse_size_feature_value(id, value, length_context, facts.tree_counting);
            match name_type {
                FeatureNameType::Normal => compare_feature_values(&value, FeatureComparison::Equal, &queried_value),
                FeatureNameType::Min => {
                    compare_feature_values(&queried_value, FeatureComparison::GreaterThanOrEqual, &value)
                }
                FeatureNameType::Max => {
                    compare_feature_values(&queried_value, FeatureComparison::LessThanOrEqual, &value)
                }
            }
        }
        QueryFeature::Range { left, right, .. } => {
            if let Some((value, comparison)) = left.as_deref() {
                let value = parse_size_feature_value(id, value, length_context, facts.tree_counting);
                let result = compare_feature_values(&value, *comparison, &queried_value);
                if result != MatchResult::True {
                    return result;
                }
            }
            if let Some((comparison, value)) = right.as_deref() {
                let value = parse_size_feature_value(id, value, length_context, facts.tree_counting);
                let result = compare_feature_values(&queried_value, *comparison, &value);
                if result != MatchResult::True {
                    return result;
                }
            }
            MatchResult::True
        }
    }
}

fn scroll_state_side_edge(side: u8) -> u8 {
    1 << (side % 4)
}

fn scroll_state_axis_edges(side: u8) -> u8 {
    scroll_state_side_edge(side) | scroll_state_side_edge(side + 2)
}

// https://drafts.csswg.org/css-conditional-5/#scroll-state-container
fn evaluate_container_scroll_state_feature(feature: &QueryFeature, facts: &ContainerFacts) -> MatchResult {
    use crate::css::css_enums::keyword;
    if !facts.scroll_state_available {
        return MatchResult::Unknown;
    }
    let (id, value) = match feature {
        QueryFeature::Boolean { id } => (*id, None),
        QueryFeature::Plain { id, value, .. } => (*id, Some(value)),
        QueryFeature::Range { .. } => return MatchResult::Unknown,
    };
    let state = match id {
        SCROLL_STATE_FEATURE_STUCK => facts.stuck,
        SCROLL_STATE_FEATURE_SCROLLABLE => facts.scrollable,
        SCROLL_STATE_FEATURE_SCROLLED => facts.scrolled,
        SCROLL_STATE_FEATURE_SNAPPED => facts.snapped,
        _ => return MatchResult::Unknown,
    };
    // In a boolean context, a feature matches when its value is anything but none.
    let Some(value) = value else {
        return if state != 0 {
            MatchResult::True
        } else {
            MatchResult::False
        };
    };
    let Some(value) = scroll_state_feature_value_keyword(id, value) else {
        return MatchResult::Unknown;
    };
    let matches = if id == SCROLL_STATE_FEATURE_SNAPPED {
        let axis_of_side = |side: u8| {
            if side.is_multiple_of(2) {
                SCROLL_STATE_SNAPPED_Y
            } else {
                SCROLL_STATE_SNAPPED_X
            }
        };
        match value {
            keyword::NONE => state == 0,
            keyword::X => state & SCROLL_STATE_SNAPPED_X != 0,
            keyword::Y => state & SCROLL_STATE_SNAPPED_Y != 0,
            keyword::BOTH => {
                state & (SCROLL_STATE_SNAPPED_X | SCROLL_STATE_SNAPPED_Y)
                    == SCROLL_STATE_SNAPPED_X | SCROLL_STATE_SNAPPED_Y
            }
            keyword::BLOCK => state & axis_of_side(facts.block_start_side) != 0,
            keyword::INLINE => state & axis_of_side(facts.inline_start_side) != 0,
            _ => return MatchResult::Unknown,
        }
    } else {
        let edges = match value {
            keyword::NONE => {
                return if state == 0 {
                    MatchResult::True
                } else {
                    MatchResult::False
                };
            }
            keyword::TOP => SCROLL_STATE_EDGE_TOP,
            keyword::RIGHT => SCROLL_STATE_EDGE_RIGHT,
            keyword::BOTTOM => SCROLL_STATE_EDGE_BOTTOM,
            keyword::LEFT => SCROLL_STATE_EDGE_LEFT,
            keyword::BLOCK_START => scroll_state_side_edge(facts.block_start_side),
            keyword::BLOCK_END => scroll_state_side_edge(facts.block_start_side + 2),
            keyword::INLINE_START => scroll_state_side_edge(facts.inline_start_side),
            keyword::INLINE_END => scroll_state_side_edge(facts.inline_start_side + 2),
            keyword::X => SCROLL_STATE_EDGE_LEFT | SCROLL_STATE_EDGE_RIGHT,
            keyword::Y => SCROLL_STATE_EDGE_TOP | SCROLL_STATE_EDGE_BOTTOM,
            keyword::BLOCK => scroll_state_axis_edges(facts.block_start_side),
            keyword::INLINE => scroll_state_axis_edges(facts.inline_start_side),
            _ => return MatchResult::Unknown,
        };
        state & edges != 0
    };
    if matches { MatchResult::True } else { MatchResult::False }
}

/// How a container condition answers a `style()` feature.
pub(crate) type EvaluateStyleFeature<'a> = dyn FnMut(&StyleFeature) -> MatchResult + 'a;

fn evaluate_container_expression(
    expression: &Expression,
    facts: &ContainerFacts,
    length_context: Option<&FfiLengthResolutionContext>,
    style: &mut EvaluateStyleFeature<'_>,
) -> MatchResult {
    evaluate_container_expression_in(expression, QueryKind::Size, facts, length_context, style)
}

fn evaluate_container_expression_in(
    expression: &Expression,
    kind: QueryKind,
    facts: &ContainerFacts,
    length_context: Option<&FfiLengthResolutionContext>,
    style: &mut EvaluateStyleFeature<'_>,
) -> MatchResult {
    match expression {
        Expression::Not(child) => match evaluate_container_expression_in(child, kind, facts, length_context, style) {
            MatchResult::False => MatchResult::True,
            MatchResult::True => MatchResult::False,
            MatchResult::Unknown => MatchResult::Unknown,
        },
        Expression::And(children) => {
            let mut result = MatchResult::True;
            for child in children {
                match evaluate_container_expression_in(child, kind, facts, length_context, style) {
                    MatchResult::False => return MatchResult::False,
                    MatchResult::Unknown => result = MatchResult::Unknown,
                    MatchResult::True => {}
                }
            }
            result
        }
        Expression::Or(children) => {
            let mut result = MatchResult::False;
            for child in children {
                match evaluate_container_expression_in(child, kind, facts, length_context, style) {
                    MatchResult::True => return MatchResult::True,
                    MatchResult::Unknown => result = MatchResult::Unknown,
                    MatchResult::False => {}
                }
            }
            result
        }
        Expression::InParens(child) | Expression::StyleFunction(child) => {
            evaluate_container_expression_in(child, kind, facts, length_context, style)
        }
        Expression::ScrollStateFunction(child) => {
            evaluate_container_expression_in(child, QueryKind::ScrollState, facts, length_context, style)
        }
        Expression::GeneralEnclosed { result, .. } | Expression::GeneralEnclosedValues { result, .. } => *result,
        Expression::QueryFeature(feature) if kind == QueryKind::ScrollState => {
            evaluate_container_scroll_state_feature(feature, facts)
        }
        Expression::QueryFeature(feature) => evaluate_container_size_feature(feature, facts, length_context),
        Expression::StyleFeature(feature) => style(feature),
        _ => MatchResult::Unknown,
    }
}

fn evaluate_media_query(query: &MediaQuery, environment: MediaEnvironment<'_>) -> MatchResult {
    let mut result = match query.media_type.as_ref().map(CssString::units) {
        None => MatchResult::True,
        Some(media_type) if equals_ascii_case_insensitive(media_type, b"all") => MatchResult::True,
        Some(media_type) if equals_ascii_case_insensitive(media_type, b"screen") => MatchResult::True,
        Some(media_type) if equals_ascii_case_insensitive(media_type, b"print") => MatchResult::False,
        Some(_) => MatchResult::False,
    };
    if result != MatchResult::False
        && let Some(condition) = &query.condition
    {
        result = match (result, evaluate_media_expression(condition, environment)) {
            (MatchResult::False, _) | (_, MatchResult::False) => MatchResult::False,
            (MatchResult::True, MatchResult::True) => MatchResult::True,
            _ => MatchResult::Unknown,
        };
    }
    if query.modifier == Some(MediaQueryModifier::Not) {
        result = match result {
            MatchResult::False => MatchResult::True,
            MatchResult::True => MatchResult::False,
            MatchResult::Unknown => MatchResult::Unknown,
        };
    }
    result
}

enum SourceSizeValue {
    Auto,
    Length(StyleValueData),
}

fn parse_sizes_attribute_source_size_value(context: &ParseContext, value: &ComponentValue) -> Option<SourceSizeValue> {
    if is_ident(value, b"auto") {
        return Some(SourceSizeValue::Auto);
    }

    let mut stream = TokenStream::new(std::slice::from_ref(value));
    let value = parse_length_from_stream(
        context,
        crate::css::property_metadata::property_id::WIDTH,
        &mut stream,
        NumericRange::NON_NEGATIVE,
    )?;
    stream.discard_whitespace();
    if stream.has_next_token() {
        return None;
    }
    if matches!(&value, StyleValueData::Calculated { .. })
        && crate::css::calc::resolve_calculated_raw_length_without_context(&value)
            .is_some_and(|value| !value.is_finite())
    {
        return None;
    }
    // NB: The property above lets a calculation hold anchor-size(), sibling-index() and random(). Without an element
    //     they have no value, whatever the lengths resolve against.
    if matches!(&value, StyleValueData::Calculated { .. }) {
        let length = FfiLengthResolutionContext::default().with_viewport_as_container();
        crate::css::calc::resolve_calculated_length_with_context(&value, &length)?;
    }
    Some(SourceSizeValue::Length(value))
}

fn default_source_size() -> StyleValueData {
    let unit = LENGTH_UNIT_NAMES.iter().position(|&unit| unit == "vw").unwrap();
    StyleValueData::Length {
        value: 100.0,
        unit: u8::try_from(unit).unwrap(),
    }
}

// https://html.spec.whatwg.org/multipage/images.html#parsing-a-sizes-attribute
fn parse_sizes_attribute(
    context: &ParseContext,
    source: TokenizerInput<'_>,
    media_environment: Option<MediaEnvironment<'_>>,
    img_auto_width: Option<f64>,
) -> StyleValueData {
    // 1. Let unparsed sizes list be the result of parsing a comma-separated list of component values
    //    from the value of element's sizes attribute (or the empty string, if the attribute is absent).
    let Some(values) = components_from_source(source) else {
        return default_source_size();
    };

    // 2. Let size be null.

    // 3. For each unparsed size in unparsed sizes list:
    for unparsed_size in values.split(ComponentValue::is_comma) {
        // 1. Remove all consecutive <whitespace-token>s from the end of unparsed size.
        //    If unparsed size is now empty, then that is a parse error; continue.
        let unparsed_size = trim_whitespace(unparsed_size);
        let Some((source_size_value, remaining)) = unparsed_size.split_last() else {
            continue;
        };

        // 2. If the last component value in unparsed size is a valid non-negative <source-size-value>,
        //    then set size to its value and remove the component value from unparsed size.
        //    Any CSS function other than the math functions is invalid.
        //    Otherwise, there is a parse error; continue.
        let Some(mut size) = parse_sizes_attribute_source_size_value(context, source_size_value) else {
            continue;
        };

        // 3. If size is auto, and img is not null, and img is being rendered, and img allows auto-sizes,
        //    then set size to the concrete object size width of img, in CSS pixels.
        if matches!(&size, SourceSizeValue::Auto)
            && let Some(width) = img_auto_width
        {
            size = SourceSizeValue::Length(StyleValueData::Length {
                value: width,
                unit: px_length_unit(),
            });
        }

        // 4. Remove all consecutive <whitespace-token>s from the end of unparsed size.
        //    If unparsed size is now empty:
        let remaining = trim_whitespace(remaining);
        if remaining.is_empty() {
            // 1. If this was not the last item in unparsed sizes list, that is a parse error.

            // 2. If size is not auto, then return size. Otherwise, continue.
            if let SourceSizeValue::Length(size) = size {
                return size;
            }
            continue;
        }

        // 5. Parse the remaining component values in unparsed size as a <media-condition>.
        //    If it does not parse correctly, or it does parse correctly but the <media-condition>
        //    evaluates to false, continue.
        let Some(condition) = parse_media_condition(remaining, &resolve_query_feature) else {
            continue;
        };
        let matches = media_environment
            .is_some_and(|environment| evaluate_media_expression(&condition, environment) == MatchResult::True);
        if !matches {
            continue;
        }

        // 6. If size is not auto, then return size. Otherwise, continue.
        if let SourceSizeValue::Length(size) = size {
            return size;
        }
    }

    // 4. Return 100vw.
    default_source_size()
}

/// The source size that parsing a sizes attribute selects, in CSS pixels.
/// https://html.spec.whatwg.org/multipage/images.html#parse-a-sizes-attribute
///
/// # Safety
/// The source, context, media environment, and optional auto width must remain readable for the
/// duration of the call. The media environment's nested pointers must be valid for their lengths.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_source_size_in_pixels(
    source: FfiUtf16View,
    context: &ParseContext,
    media_environment: &FfiMediaEnvironment<'_>,
    img_auto_width: Option<&f64>,
) -> f64 {
    let source = source.units().expect("the sizes attribute has a text");
    let media_environment = media_environment.borrow();
    let source_size = parse_sizes_attribute(context, source, Some(media_environment), img_auto_width.copied());

    // https://html.spec.whatwg.org/multipage/images.html#source-size-2
    // When a source size has a unit relative to the viewport, it must be interpreted relative to the img element's
    // node document's viewport. Other units must be interpreted the same as in Media Queries.

    // https://drafts.csswg.org/mediaqueries/#units
    // Relative length units in media queries are based on the initial value, which means that units are never
    // based on results of declarations.
    let viewport = media_environment
        .features
        .map_or_else(Default::default, |features| features.viewport);
    let length = FfiLengthResolutionContext::outside_an_element(viewport);
    let pixels = match &source_size {
        StyleValueData::Length { value, unit } => absolutize_length(*value, usize::from(*unit), &length).px,
        calculated => crate::css::calc::resolve_calculated_length_with_context(calculated, &length)
            .expect("a source size resolves without an element"),
    };
    CssPixels::nearest_value_for(pixels).to_double()
}

pub(crate) fn declared_namespaces_from_context<'a>(context: &ParseContext<'a>) -> Vec<TokenizerInput<'a>> {
    context
        .declared_namespaces
        .into_iter()
        .flat_map(|namespaces| namespaces.prefixes.iter())
        .map(|namespace| TokenizerInput::Utf16(namespace.units()))
        .collect()
}

/// The supports condition of `source`, whose feature results are captured while parsing.
pub(crate) fn parse_supports_condition_handle(
    source: TokenizerInput<'_>,
    context: &ParseContext,
) -> Option<Arc<FfiQueryHandle>> {
    let declared_namespaces = declared_namespaces_from_context(context);
    let expression = parse_supports_condition(source, &|kind, value| {
        supports_feature_matches(context, &declared_namespaces, kind, value)
    })?;
    Some(Arc::new(FfiQueryHandle {
        tree: QueryTree::Expression {
            expression,
            kind: QueryKind::Supports,
        },
    }))
}

/// Adds one strong reference to a borrowed query handle.
///
/// # Safety
/// `handle` must be null or point to a live query handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn css_query_ref(handle: *const FfiQueryHandle) -> *const FfiQueryHandle {
    if !handle.is_null() {
        unsafe { Arc::increment_strong_count(handle) };
    }
    handle
}

/// Releases one strong reference to a query handle.
#[unsafe(no_mangle)]
pub extern "C" fn css_query_unref(handle: OwnedArc<FfiQueryHandle>) {
    drop(handle);
}

/// Evaluates a retained supports condition whose feature results were captured while parsing.
/// Returns 3 when the handle does not contain a supports expression.
#[unsafe(no_mangle)]
pub extern "C" fn css_query_evaluate_supports(handle: Option<&FfiQueryHandle>) -> u8 {
    handle
        .and_then(FfiQueryHandle::evaluate_supports)
        .map_or(3, |result| result as u8)
}

/// Evaluate a retained container condition against a container's facts, answering its `style()`
/// features with `style`.
///
/// # Safety
/// The length resolution context in `facts`, if any, must be readable for the call.
pub unsafe fn evaluate_container_query(
    handle: &FfiQueryHandle,
    facts: &ContainerFacts,
    style: &mut EvaluateStyleFeature<'_>,
) -> MatchResult {
    let QueryTree::Expression { expression, kind } = &handle.tree else {
        return MatchResult::Unknown;
    };
    if !matches!(kind, QueryKind::Size | QueryKind::Style) {
        return MatchResult::Unknown;
    }
    if !facts.container_available {
        return MatchResult::Unknown;
    }
    let length_context = unsafe {
        facts
            .length_resolution_context
            .cast::<FfiLengthResolutionContext>()
            .as_ref()
    };
    evaluate_container_expression(expression, facts, length_context, style)
}

/// The text of a retained query condition.
pub(crate) fn serialized_query_condition(handle: &FfiQueryHandle) -> ak::Utf16String {
    let QueryTree::Expression { expression, kind } = &handle.tree else {
        unreachable!("the condition of a rule is an expression")
    };
    let mut sink = TextSink::new();
    serialize_expression(&mut sink, expression, *kind);
    sink.into_utf16_string()
}

/// Whether a retained supports condition matches.
pub(crate) fn supports_query_matches(handle: &FfiQueryHandle) -> bool {
    css_query_evaluate_supports(Some(handle)) == 1
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_single_container_query(source: &[u8]) -> Option<Expression> {
        let mut conditions = parse_container_condition_list(source, &resolve_query_feature)?;
        if conditions.len() != 1 || conditions[0].name.is_some() {
            return None;
        }
        conditions.pop()?.query
    }

    #[test]
    fn resolves_media_and_size_feature_names() {
        for (id, metadata) in MEDIA_FEATURES.iter().enumerate() {
            let name = metadata.name.encode_utf16().collect::<Vec<_>>();
            assert_eq!(
                media_feature_from_name(&name),
                Some((u8::try_from(id).unwrap(), metadata.allows_range))
            );
            let uppercase_name = metadata.name.to_ascii_uppercase().encode_utf16().collect::<Vec<_>>();
            assert_eq!(
                media_feature_from_name(&uppercase_name),
                Some((u8::try_from(id).unwrap(), metadata.allows_range))
            );
        }
        assert_eq!(
            media_feature_from_name(&"unknown".encode_utf16().collect::<Vec<_>>()),
            None
        );

        let expected_size_features = [
            ("aspect-ratio", true),
            ("block-size", true),
            ("height", true),
            ("inline-size", true),
            ("orientation", false),
            ("width", true),
        ];
        assert_eq!(
            SIZE_FEATURES
                .iter()
                .map(|metadata| (metadata.name, metadata.allows_range))
                .collect::<Vec<_>>(),
            expected_size_features
        );
        for (id, (name, allows_range)) in expected_size_features.into_iter().enumerate() {
            let name = name.to_ascii_uppercase().encode_utf16().collect::<Vec<_>>();
            assert_eq!(
                feature_from_name(
                    SIZE_FEATURES.iter().map(|entry| (entry.name, entry.allows_range)),
                    &name
                ),
                Some((u8::try_from(id).unwrap(), allows_range))
            );
        }
        assert_eq!(
            feature_from_name(
                SIZE_FEATURES.iter().map(|entry| (entry.name, entry.allows_range)),
                &"unknown".encode_utf16().collect::<Vec<_>>()
            ),
            None
        );
    }

    #[test]
    fn parses_media_query_lists_and_replaces_invalid_queries() {
        let queries = parse_media_query_list(
            b"screen and (width >= 600px), (orientation: landscape), not or".as_slice(),
            &resolve_query_feature,
        )
        .unwrap();
        assert_eq!(queries.len(), 3);
        assert!(queries[0].valid);
        assert!(queries[1].valid);
        assert!(!queries[2].valid);
    }

    #[test]
    fn parses_media_boolean_operators_and_ranges() {
        let values = components_from_source(b"(400px < width <= 800px) and (not (orientation))".as_slice()).unwrap();
        assert!(matches!(
            parse_media_condition(&values, &resolve_query_feature),
            Some(Expression::And(_))
        ));
        let values = components_from_source(b"(width) and (orientation) or (width)".as_slice()).unwrap();
        assert!(parse_media_condition(&values, &resolve_query_feature).is_none());
        assert!(
            !parse_media_query_list(b"(not (width) and (orientation))".as_slice(), &resolve_query_feature).unwrap()[0]
                .valid
        );
    }

    #[test]
    fn a_screen_with_high_dynamic_range_also_matches_standard() {
        let matches = |screen_shows_high_dynamic_range, source: &str| {
            let features = MediaFeatureEnvironment {
                screen_shows_high_dynamic_range,
                ..Default::default()
            };
            let queries = parse_media_query_list(source.as_bytes(), &resolve_query_feature).unwrap();
            evaluate_media_query(&queries[0], FfiMediaEnvironment::new(Some(&features)).borrow()) == MatchResult::True
        };
        for query in [
            "(dynamic-range: high)",
            "(dynamic-range: standard)",
            "(video-dynamic-range: high)",
            "(video-dynamic-range: standard)",
        ] {
            assert!(matches(true, query), "{query}");
        }

        assert!(!matches(false, "(dynamic-range: high)"));
        assert!(matches(false, "(dynamic-range: standard)"));
    }

    #[test]
    fn parses_sizes_attributes() {
        let value_context = FfiValueParsingContext {
            kind: FfiValueParsingContextKind::Property,
            value: crate::css::property_metadata::property_id::WIDTH,
            secondary_value: 0,
            name: Default::default(),
        };
        let context = media_value_parse_context(&value_context);
        let features = MediaFeatureEnvironment {
            inner_width: 800,
            ..Default::default()
        };
        let parse = |source: &str, auto_width| {
            parse_sizes_attribute(
                &context,
                source.as_bytes().into(),
                Some(FfiMediaEnvironment::new(Some(&features)).borrow()),
                auto_width,
            )
        };
        let unit = |name| u8::try_from(LENGTH_UNIT_NAMES.iter().position(|&unit| unit == name).unwrap()).unwrap();
        let assert_length = |source, expected_value, expected_unit, auto_width| {
            let StyleValueData::Length { value, unit } = parse(source, auto_width) else {
                panic!("sizes attribute did not produce a length: {source}")
            };
            assert_eq!(value, expected_value, "{source}");
            assert_eq!(unit, expected_unit, "{source}");
        };

        assert_length("60px", 60.0, unit("px"), None);
        assert_length("(min-width: 0px) 40px, 60px", 40.0, unit("px"), None);
        assert_length("(width < 0px) 40px, 60px", 60.0, unit("px"), None);
        assert_length("10%, 60px", 60.0, unit("px"), None);
        assert_length("40px, 60px", 40.0, unit("px"), None);
        assert_length("calc(1px / 0), 60px", 60.0, unit("px"), None);
        assert_length("foo(40px), 60px", 60.0, unit("px"), None);
        assert_length("auto, 60px", 35.0, unit("px"), Some(35.0));
        assert_length("auto, 60px", 60.0, unit("px"), None);
        assert_length("", 100.0, unit("vw"), None);
    }

    #[test]
    fn parses_supports_features() {
        let supported = |_, _: &[u16]| true;
        assert!(matches!(
            parse_supports_condition(b"(display: grid) and selector(:has(*))".as_slice(), &supported),
            Some(Expression::And(_))
        ));
        assert!(matches!(
            parse_supports_condition(b"font-tech(color-COLRv1)".as_slice(), &supported),
            Some(Expression::SupportsFeature(SupportsFeature::FontTech { .. }))
        ));
        assert!(
            parse_supports_condition(
                b"(display: grid) or (color: red) and (width: 1px)".as_slice(),
                &supported
            )
            .is_none()
        );
        assert!(parse_supports_condition(b"(--: a)".as_slice(), &supported).is_some());
        assert!(parse_supports_condition(b"(display : grid)".as_slice(), &supported).is_some());
        assert!(parse_supports_declaration_from_source(b"display : grid".as_slice(), &supported).is_some());
    }

    #[test]
    fn evaluates_supports_features_without_cpp() {
        let value_context = FfiValueParsingContext {
            kind: FfiValueParsingContextKind::Property,
            value: 0,
            secondary_value: 0,
            name: Default::default(),
        };
        let context = media_value_parse_context(&value_context);
        let utf16 = |value: &str| value.encode_utf16().collect::<Vec<_>>();
        let evaluate = |kind, value: &[u16]| supports_feature_matches(&context, &[], kind, value);

        for (kind, name) in [
            (SupportsFeatureKind::FontFormat, "WOFF2"),
            (SupportsFeatureKind::FontTech, "COLOR-COLRV1"),
            (SupportsFeatureKind::AtRule, "-WEBKIT-KEYFRAMES"),
            (SupportsFeatureKind::Env, "preferred-text-scale"),
        ] {
            assert!(evaluate(kind, &utf16(name)), "{name}");
        }
        for (kind, name) in [
            (SupportsFeatureKind::FontFormat, "svg"),
            (SupportsFeatureKind::FontTech, "features-graphite"),
            (SupportsFeatureKind::AtRule, "charset"),
            (SupportsFeatureKind::Env, "unknown"),
        ] {
            assert!(!evaluate(kind, &utf16(name)), "{name}");
        }
        assert!(evaluate(SupportsFeatureKind::Declaration, &utf16("display: grid")));
        assert!(evaluate(SupportsFeatureKind::Selector, &utf16(":has(*)")));
        assert!(!evaluate(SupportsFeatureKind::Selector, &utf16("a, b")));
        assert!(!evaluate(SupportsFeatureKind::Selector, &utf16("::-webkit-unknown")));

        let namespace = utf16("known");
        assert!(supports_feature_matches(
            &context,
            &[TokenizerInput::Utf16(namespace.as_slice())],
            SupportsFeatureKind::Selector,
            &utf16("known|a")
        ));
        assert!(!supports_feature_matches(
            &context,
            &[TokenizerInput::Utf16(namespace.as_slice())],
            SupportsFeatureKind::Selector,
            &utf16("missing|a")
        ));
    }

    #[test]
    fn supports_rejects_contextual_pseudo_elements() {
        let value_context = FfiValueParsingContext {
            kind: FfiValueParsingContextKind::Property,
            value: 0,
            secondary_value: 0,
            name: Default::default(),
        };
        let context = media_value_parse_context(&value_context);
        let selectors = [
            ":is(::before)",
            ":where(.ok, ::after)",
            ":is(.ok, :unknown)",
            ":not(::before)",
            ":not(:is(::before))",
            ":has(::before)",
            ":has(:is(::before))",
            ":nth-child(2n of ::before)",
            ":nth-last-child(2n of :is(::before))",
            ":host(::before)",
            ":host(:is(::before))",
            "::slotted(::before)",
            "::slotted(:where(.ok, ::before))",
            ":is(::slotted(.ok))",
            "::-webkit-unknown",
        ];
        let wrongly_supported: Vec<_> = selectors
            .into_iter()
            .filter(|source| {
                let units: Vec<_> = source.encode_utf16().collect();
                supports_feature_matches(&context, &[], SupportsFeatureKind::Selector, &units)
            })
            .collect();
        assert!(
            wrongly_supported.is_empty(),
            "incorrectly supported: {wrongly_supported:?}"
        );
    }

    #[test]
    fn supports_valid_pseudo_elements_and_real_nested_selectors() {
        let value_context = FfiValueParsingContext {
            kind: FfiValueParsingContextKind::Property,
            value: 0,
            secondary_value: 0,
            name: Default::default(),
        };
        let context = media_value_parse_context(&value_context);
        for source in [
            "::before",
            "div::after",
            "::part(foo)",
            "::slotted(.ok)",
            "::slotted(:is(.ok, :hover))",
            ":is(.ok, :hover)",
            ":where(:not(.bad), :has(.child))",
            ":nth-child(2n of :is(.ok, .other))",
            ":host(:is(.ok, .other))",
        ] {
            let units: Vec<_> = source.encode_utf16().collect();
            assert!(
                supports_feature_matches(&context, &[], SupportsFeatureKind::Selector, &units),
                "{source}"
            );
        }
    }

    #[test]
    fn supports_validation_does_not_change_forgiving_stylesheet_parsing() {
        let units: Vec<_> = ":is(.ok, ::before)".encode_utf16().collect();
        assert!(parse_selector_list(&units, &[], SelectorType::Standalone, SelectorParsingMode::Standard).is_ok());
    }

    #[test]
    fn parses_container_size_and_style_queries() {
        let values = components_from_source(b"--".as_slice()).unwrap();
        assert!(matches!(
            parse_style_range_value(&values),
            Some(StyleRangeValue::Components(_))
        ));
        assert!(matches!(
            parse_single_container_query(b"(width > 10px) and style(--theme: dark)"),
            Some(Expression::And(_))
        ));
        let conditions = parse_container_condition_list(
            b"card (width > 10px), style(--theme: dark)".as_slice(),
            &resolve_query_feature,
        )
        .unwrap();
        assert_eq!(conditions.len(), 2);
        assert_eq!(
            conditions[0].name.as_ref().map(AsRef::as_ref),
            Some("card".encode_utf16().collect::<Vec<_>>().as_slice())
        );
        assert!(matches!(
            parse_single_container_query(b"style(1 < --level < 3)"),
            Some(Expression::StyleFunction(_))
        ));
        assert!(matches!(
            parse_single_container_query(b"style(--foo: bar;)"),
            Some(Expression::StyleFunction(_))
        ));
        assert!(matches!(
            parse_single_container_query(b"style(10px < 10em !)"),
            Some(Expression::StyleFunction(_))
        ));
    }

    #[test]
    fn parses_and_serializes_scroll_state_queries() {
        let serialize = |source: &[u8]| {
            let expression = parse_single_container_query(source).unwrap();
            let mut sink = TextSink::new();
            serialize_expression(&mut sink, &expression, QueryKind::Size);
            String::from_utf16(&sink.into_utf16()).unwrap()
        };
        assert_eq!(
            serialize(b"scroll-state(        stuck:top)"),
            "scroll-state(stuck: top)"
        );
        assert_eq!(serialize(b"scroll-STate(stuck)"), "scroll-state(stuck)");
        assert_eq!(
            serialize(b"scroll-state(  ( stuck: BOTTOM) OR ( STUCK: inline-START  ) )"),
            "scroll-state((stuck: bottom) or (stuck: inline-start))"
        );
        assert_eq!(serialize(b"scroll-STate(stuck:    )"), "scroll-STate(stuck:    )");

        let requirements = |source: &[u8]| container_requirements(&parse_single_container_query(source).unwrap());
        for known in [
            b"scroll-state(snapped: both)".as_slice(),
            b"scroll-state(not ((scrollable: bottom) and (scrollable: right)))",
            b"(scroll-state(scrolled: inline-end))",
        ] {
            assert_eq!(requirements(known), CONTAINER_QUERY_REQUIRES_SCROLL_STATE);
        }
        for unknown in [
            b"scroll-state(stuck: x)".as_slice(),
            b"scroll-state(snapped: top)",
            b"scroll-state(stuck: auto)",
            b"scroll-state(stuck:)",
            b"scroll-state(--foo)",
            b"scroll-state(style(stuck: top))",
            b"style(scroll-state(stuck: top))",
        ] {
            assert_ne!(requirements(unknown) & CONTAINER_QUERY_HAS_UNKNOWN_FEATURE, 0);
        }
    }

    #[test]
    fn keeps_general_enclosed_forgiving() {
        assert!(matches!(
            parse_supports_condition(b"future(foo bar)".as_slice(), &|_, _| false),
            Some(Expression::GeneralEnclosed {
                result: MatchResult::False,
                ..
            })
        ));
        assert!(matches!(
            parse_single_container_query(b"future(foo bar)"),
            Some(Expression::GeneralEnclosed {
                result: MatchResult::Unknown,
                ..
            })
        ));
    }

    #[test]
    fn serializes_media_feature_values_from_generated_metadata() {
        let serialize = |feature_name: &str, source: &[u8]| {
            let id = MEDIA_FEATURES
                .iter()
                .position(|metadata| metadata.name == feature_name)
                .and_then(|id| u8::try_from(id).ok())
                .unwrap();
            let value = QueryFeatureValue::new(&components_from_source(source).unwrap());
            let mut sink = TextSink::new();
            serialize_query_feature_value(&mut sink, &value, id, QueryKind::Media);
            String::from_utf16(&sink.into_utf16()).unwrap()
        };

        assert_eq!(serialize("aspect-ratio", b"1/3"), "1 / 3");
        assert_eq!(serialize("device-aspect-ratio", b"4 / 3"), "4 / 3");
        assert_eq!(serialize("resolution", b"calc(1x + 2x)"), "calc(3dppx)");
    }

    #[test]
    fn container_requirement_bits_cover_every_ffi_capability() {
        let requirement_for_id = |id| container_requirements(&Expression::QueryFeature(QueryFeature::Boolean { id }));
        assert_eq!(
            requirement_for_id(0),
            CONTAINER_QUERY_REQUIRES_WIDTH | CONTAINER_QUERY_REQUIRES_HEIGHT
        );
        assert_eq!(requirement_for_id(1), CONTAINER_QUERY_REQUIRES_BLOCK_SIZE);
        assert_eq!(requirement_for_id(2), CONTAINER_QUERY_REQUIRES_HEIGHT);
        assert_eq!(requirement_for_id(3), CONTAINER_QUERY_REQUIRES_INLINE_SIZE);
        assert_eq!(requirement_for_id(5), CONTAINER_QUERY_REQUIRES_WIDTH);
        assert_eq!(requirement_for_id(u8::MAX), CONTAINER_QUERY_HAS_UNKNOWN_FEATURE);
        assert_eq!(CONTAINER_QUERY_REQUIRES_SCROLL_STATE, 1 << 5);

        let style = Expression::StyleFunction(Box::new(Expression::And(Vec::new())));
        assert_eq!(container_requirements(&style), CONTAINER_QUERY_REQUIRES_STYLE);
    }

    #[test]
    fn rejects_non_supports_handles_without_panicking() {
        let handle = FfiQueryHandle {
            tree: QueryTree::Expression {
                expression: Expression::And(Vec::new()),
                kind: QueryKind::Media,
            },
        };

        assert_eq!(css_query_evaluate_supports(None), 3);
        assert_eq!(css_query_evaluate_supports(Some(&handle)), 3);
    }
}
