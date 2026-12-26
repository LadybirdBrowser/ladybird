/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Front-end parser for CSS calculations.

// Calculation trees are main-thread-only because some leaves retain C++ style values.
#![allow(clippy::arc_with_non_send_sync)]

use super::value_parser::{
    ANGLE_UNIT_NAMES, FLEX_UNIT_NAMES, FREQUENCY_UNIT_NAMES, NumericRange, ParseContext, RESOLUTION_UNIT_NAMES,
    RandomFunctionIndex, TIME_UNIT_NAMES, context_allows_tree_counting_functions,
    parse_calculated_numeric_value_with_ranges,
};
use crate::css::calc::{
    CalcNode, CalcNumericType, CalcNumericValue, CalcRoundingStrategy, base_type_from_value_type,
    resolve_as_for_value_type, simplify_parsed_calculation,
};
use crate::css::css_enums::{keyword_from_ascii_case_insensitive, keyword_to_channel_keyword};
use crate::css::css_string::CssString;
use crate::css::css_tokenizer::ParserTokenKind;
use crate::css::math_functions::{MathFunction, math_function_from_name};
use crate::css::parser::component_value::{ComponentKind, ComponentValue};
use crate::css::parser::positions_shapes_parser::{parse_anchor_function, parse_anchor_size_function};
use crate::css::property_metadata::property_name;
use crate::css::style_compute::LENGTH_UNIT_NAMES;
use crate::css::style_value::RandomValueSharingPayload;
use crate::css::style_value::StyleValueBox;
use crate::css::style_value::{RetainedStyleValueData, StyleValueData};
use crate::css::value_codes::{VALUE_TYPE_ANGLE, VALUE_TYPE_NUMBER};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CalcParseError {
    Invalid,
    NotHandled,
}

type Result<T> = std::result::Result<T, CalcParseError>;

#[derive(Clone, Copy)]
pub(crate) struct CalcParserContext<'a> {
    pub percentages_resolve_as: Option<u8>,
    pub allow_percentages: bool,
    pub property: u16,
    pub random_function_index: Option<&'a RandomFunctionIndex>,
    pub allowed_color_channels: u64,
    /// Whether the calc-size() size keyword may appear, as in a calc-size() calculation.
    pub allow_size_keyword: bool,
    pub allow_random_functions: bool,
    pub parse_context: Option<&'a ParseContext<'a>>,
}

impl CalcParserContext<'_> {
    #[cfg(test)]
    fn for_test(percentages_resolve_as: Option<u8>) -> Self {
        Self {
            percentages_resolve_as,
            allow_percentages: true,
            property: 0,
            random_function_index: None,
            allowed_color_channels: 0,
            allow_size_keyword: false,
            allow_random_functions: false,
            parse_context: None,
        }
    }
}

fn equals_ascii_case_insensitive(value: &[u16], expected: &[u8]) -> bool {
    value.len() == expected.len()
        && value
            .iter()
            .zip(expected)
            .all(|(&left, &right)| u8::try_from(left).is_ok_and(|left| left.eq_ignore_ascii_case(&right)))
}

fn unit_index(unit: &[u16], names: &[&str]) -> Option<u8> {
    names
        .iter()
        .position(|name| equals_ascii_case_insensitive(unit, name.as_bytes()))
        .and_then(|index| u8::try_from(index).ok())
}

struct CalculationParser<'a> {
    values: &'a [ComponentValue],
    position: usize,
    context: CalcParserContext<'a>,
}

impl<'a> CalculationParser<'a> {
    fn new(values: &'a [ComponentValue], context: CalcParserContext<'a>) -> Self {
        Self {
            values,
            position: 0,
            context,
        }
    }

    fn parse(mut self) -> Result<Arc<CalcNode>> {
        self.skip_whitespace();
        let root = self.parse_sum()?;
        if self.position != self.values.len() {
            return Err(CalcParseError::Invalid);
        }
        simplify_parsed_calculation(root, self.context.percentages_resolve_as)
            .map(|(root, _)| root)
            .ok_or(CalcParseError::Invalid)
    }

    fn parse_sum(&mut self) -> Result<Arc<CalcNode>> {
        let mut children = vec![self.parse_product()?];
        while let Some(operator) = self.peek_operator()
            && matches!(operator, b'+' | b'-')
        {
            // https://drafts.csswg.org/css-values-4/#calc-syntax
            // In addition, whitespace is required on both sides of the + and - operators.
            if !self.values[self.position - 1].is_whitespace()
                || !self
                    .values
                    .get(self.position + 1)
                    .is_some_and(ComponentValue::is_whitespace)
            {
                return Err(CalcParseError::Invalid);
            }
            self.position += 1;
            self.skip_whitespace();
            let child = self.parse_product()?;
            children.push(if operator == b'-' {
                Arc::new(CalcNode::Negate(child))
            } else {
                child
            });
        }
        Ok(match children.as_slice() {
            [child] => child.clone(),
            _ => Arc::new(CalcNode::Sum(children)),
        })
    }

    fn parse_product(&mut self) -> Result<Arc<CalcNode>> {
        let mut product = self.parse_leaf()?;
        while let Some(operator) = self.peek_operator()
            && matches!(operator, b'*' | b'/')
        {
            self.position += 1;
            self.skip_whitespace();
            let child = self.parse_leaf()?;
            let child = if operator == b'/' {
                Arc::new(CalcNode::Invert(child))
            } else {
                child
            };
            // NB: ValueParsing.cpp groups the first binary product in a run,
            //     then repeats. Preserve that left nesting so simplification
            //     can fold a canonical prefix before an unresolved unit.
            product = Arc::new(CalcNode::Product(vec![product, child]));
        }
        Ok(product)
    }

    fn skip_whitespace(&mut self) {
        while self
            .values
            .get(self.position)
            .is_some_and(ComponentValue::is_whitespace)
        {
            self.position += 1;
        }
    }

    fn peek_operator(&self) -> Option<u8> {
        let value = self.values.get(self.position)?;
        b"+-*/".iter().copied().find(|&operator| value.is_delim(operator))
    }

    fn parse_leaf(&mut self) -> Result<Arc<CalcNode>> {
        let value = self.values.get(self.position).ok_or(CalcParseError::Invalid)?;
        if self.peek_operator().is_some() {
            return Err(CalcParseError::Invalid);
        }
        self.position += 1;
        self.skip_whitespace();
        match &value.kind {
            ComponentKind::SimpleBlock {
                opening: ParserTokenKind::OpenParen,
                values,
            } => parse_a_calculation(values, self.context),
            ComponentKind::Function { name, values } => {
                if math_function_from_name(name).is_none() {
                    return parse_non_math_function(value, name, values, self.context);
                }
                parse_a_calc_function_node(name, values, self.context)
            }
            ComponentKind::Token(ParserTokenKind::Ident(identifier)) => parse_calc_keyword(identifier, self.context),
            ComponentKind::Token(ParserTokenKind::Number { value, number_type }) => {
                Ok(Arc::new(CalcNode::Numeric(CalcNumericValue::Number {
                    value: *value,
                    number_type: *number_type as u8,
                })))
            }
            ComponentKind::Token(ParserTokenKind::Percentage { value, .. }) => {
                // https://drafts.csswg.org/css-values-4/#calc-context
                // Math functions always inherit the calculation context from wherever they’re used.
                if !self.context.allow_percentages {
                    return Err(CalcParseError::Invalid);
                }
                Ok(Arc::new(CalcNode::Numeric(CalcNumericValue::Percentage(*value))))
            }
            ComponentKind::Token(ParserTokenKind::Dimension { value, unit, .. }) => {
                let numeric = if let Some(unit) = unit_index(unit, &LENGTH_UNIT_NAMES) {
                    CalcNumericValue::Length { value: *value, unit }
                } else if let Some(unit) = unit_index(unit, &ANGLE_UNIT_NAMES) {
                    CalcNumericValue::Angle { value: *value, unit }
                } else if let Some(unit) = unit_index(unit, &FLEX_UNIT_NAMES) {
                    CalcNumericValue::Flex { value: *value, unit }
                } else if let Some(unit) = unit_index(unit, &FREQUENCY_UNIT_NAMES) {
                    CalcNumericValue::Frequency { value: *value, unit }
                } else if let Some(unit) = unit_index(unit, &RESOLUTION_UNIT_NAMES) {
                    CalcNumericValue::Resolution { value: *value, unit }
                } else if let Some(unit) = unit_index(unit, &TIME_UNIT_NAMES) {
                    CalcNumericValue::Time { value: *value, unit }
                } else {
                    return Err(CalcParseError::Invalid);
                };
                Ok(Arc::new(CalcNode::Numeric(numeric)))
            }
            _ => Err(CalcParseError::Invalid),
        }
    }
}

fn parse_non_math_function(
    value: &ComponentValue,
    name: &[u16],
    arguments: &[ComponentValue],
    context: CalcParserContext,
) -> Result<Arc<CalcNode>> {
    let parse_context = context.parse_context.ok_or(CalcParseError::NotHandled)?;
    if (equals_ascii_case_insensitive(name, b"sibling-count") || equals_ascii_case_insensitive(name, b"sibling-index"))
        && arguments.iter().all(ComponentValue::is_whitespace)
        && context_allows_tree_counting_functions(parse_context)
    {
        return Ok(Arc::new(CalcNode::NonMathFunction {
            value: RetainedStyleValueData::from_owned(StyleValueData::TreeCountingFunction {
                function: u8::from(equals_ascii_case_insensitive(name, b"sibling-index")),
                computed_type: 0,
            }),
            numeric_type: CalcNumericType::default(),
        }));
    }
    let parsed = parse_anchor_function(parse_context, context.property, value)
        .or_else(|| parse_anchor_size_function(parse_context, context.property, value));
    let Some(parsed) = parsed else {
        return Err(CalcParseError::NotHandled);
    };
    let mut numeric_type = CalcNumericType::default();
    numeric_type.exponents[0] = Some(1);
    Ok(Arc::new(CalcNode::NonMathFunction {
        value: RetainedStyleValueData::from_owned(parsed),
        numeric_type,
    }))
}

fn parse_calc_keyword(identifier: &[u16], context: CalcParserContext) -> Result<Arc<CalcNode>> {
    if let Some(channel) = keyword_from_ascii_case_insensitive(identifier).and_then(keyword_to_channel_keyword)
        && context.allowed_color_channels & (1 << channel) != 0
    {
        return Ok(Arc::new(CalcNode::ChannelKeyword(channel)));
    }
    if context.allow_size_keyword && equals_ascii_case_insensitive(identifier, b"size") {
        return Ok(Arc::new(CalcNode::SizeKeyword));
    }
    let value = if equals_ascii_case_insensitive(identifier, b"e") {
        std::f64::consts::E
    } else if equals_ascii_case_insensitive(identifier, b"pi") {
        std::f64::consts::PI
    } else if equals_ascii_case_insensitive(identifier, b"infinity") {
        f64::INFINITY
    } else if equals_ascii_case_insensitive(identifier, b"-infinity") {
        f64::NEG_INFINITY
    } else if equals_ascii_case_insensitive(identifier, b"nan") {
        f64::NAN
    } else {
        return Err(CalcParseError::Invalid);
    };
    Ok(Arc::new(CalcNode::Numeric(CalcNumericValue::Number {
        value,
        number_type: 0,
    })))
}

fn split_arguments(values: &[ComponentValue]) -> Vec<&[ComponentValue]> {
    values.split(ComponentValue::is_comma).collect()
}

fn parse_argument(values: &[ComponentValue], context: CalcParserContext) -> Result<Arc<CalcNode>> {
    parse_a_calculation(values, context)
}

fn argument_type(node: &Arc<CalcNode>, percentages_resolve_as: Option<u8>) -> Result<CalcNumericType> {
    simplify_parsed_calculation(node.clone(), percentages_resolve_as)
        .map(|(_, numeric_type)| numeric_type)
        .ok_or(CalcParseError::Invalid)
}

fn accepts_number(numeric_type: &CalcNumericType, percentages_resolve_as: Option<u8>) -> bool {
    numeric_type.matches_number(resolve_as_for_value_type(percentages_resolve_as))
}

fn accepts_dimension_or_percentage(numeric_type: &CalcNumericType) -> bool {
    numeric_type.matches_dimension_category() || numeric_type.matches_percentage()
}

fn require_same(types: &[CalcNumericType]) -> Result<()> {
    types
        .windows(2)
        .all(|types| types[0] == types[1])
        .then_some(())
        .ok_or(CalcParseError::Invalid)
}

fn require_consistent(types: &[CalcNumericType]) -> Result<CalcNumericType> {
    let (first, rest) = types.split_first().ok_or(CalcParseError::Invalid)?;
    rest.iter()
        .try_fold(*first, |sum, next| sum.added_to(next).ok_or(CalcParseError::Invalid))
}

fn parse_variadic(
    arguments: &[&[ComponentValue]],
    context: CalcParserContext,
    constructor: impl FnOnce(Vec<Arc<CalcNode>>) -> CalcNode,
) -> Result<Arc<CalcNode>> {
    if arguments.is_empty() {
        return Err(CalcParseError::Invalid);
    }
    let nodes = arguments
        .iter()
        .map(|argument| parse_argument(argument, context))
        .collect::<Result<Vec<_>>>()?;
    let types = nodes
        .iter()
        .map(|node| argument_type(node, context.percentages_resolve_as))
        .collect::<Result<Vec<_>>>()?;
    if !types.iter().all(accepts_dimension_or_percentage) {
        return Err(CalcParseError::Invalid);
    }
    require_consistent(&types)?;
    Ok(Arc::new(constructor(nodes)))
}

fn parse_fixed_arguments(
    arguments: &[&[ComponentValue]],
    count: usize,
    context: CalcParserContext,
) -> Result<Vec<Arc<CalcNode>>> {
    if arguments.len() != count {
        return Err(CalcParseError::Invalid);
    }
    arguments
        .iter()
        .map(|argument| parse_argument(argument, context))
        .collect()
}

pub(crate) fn parse_a_calc_function_node(
    name: &[u16],
    values: &[ComponentValue],
    context: CalcParserContext,
) -> Result<Arc<CalcNode>> {
    let percentages_resolve_as = context.percentages_resolve_as;
    let function = math_function_from_name(name).ok_or(CalcParseError::NotHandled)?;
    if function == MathFunction::Calc {
        return parse_a_calculation(values, context);
    }

    let mut progress_no_clamp = false;
    let mut function_values = values;
    if function == MathFunction::Progress {
        let first_non_whitespace = values.iter().position(|value| !value.is_whitespace());
        if first_non_whitespace.is_some_and(|index| {
            values[index]
                .ident()
                .is_some_and(|ident| equals_ascii_case_insensitive(ident, b"no-clamp"))
        }) {
            progress_no_clamp = true;
            function_values = &values[first_non_whitespace.unwrap() + 1..];
        }
    }
    let arguments = split_arguments(function_values);
    let root = match function {
        MathFunction::Min => parse_variadic(&arguments, context, CalcNode::Min)?,
        MathFunction::Max => parse_variadic(&arguments, context, CalcNode::Max)?,
        MathFunction::Hypot => parse_variadic(&arguments, context, CalcNode::Hypot)?,
        MathFunction::Abs | MathFunction::Sign => {
            let nodes = parse_fixed_arguments(&arguments, 1, context)?;
            if !accepts_dimension_or_percentage(&argument_type(&nodes[0], percentages_resolve_as)?) {
                return Err(CalcParseError::Invalid);
            }
            Arc::new(if function == MathFunction::Abs {
                CalcNode::Abs(nodes[0].clone())
            } else {
                CalcNode::Sign(nodes[0].clone())
            })
        }
        MathFunction::Sin | MathFunction::Cos | MathFunction::Tan => {
            let nodes = parse_fixed_arguments(&arguments, 1, context)?;
            let numeric_type = argument_type(&nodes[0], percentages_resolve_as)?;
            if !accepts_number(&numeric_type, percentages_resolve_as) && !numeric_type.matches_dimension(1, None) {
                return Err(CalcParseError::Invalid);
            }
            Arc::new(match function {
                MathFunction::Sin => CalcNode::Sin(nodes[0].clone()),
                MathFunction::Cos => CalcNode::Cos(nodes[0].clone()),
                _ => CalcNode::Tan(nodes[0].clone()),
            })
        }
        MathFunction::Asin | MathFunction::Acos | MathFunction::Atan | MathFunction::Sqrt | MathFunction::Exp => {
            let nodes = parse_fixed_arguments(&arguments, 1, context)?;
            if !accepts_number(
                &argument_type(&nodes[0], percentages_resolve_as)?,
                percentages_resolve_as,
            ) {
                return Err(CalcParseError::Invalid);
            }
            Arc::new(match function {
                MathFunction::Asin => CalcNode::Asin(nodes[0].clone()),
                MathFunction::Acos => CalcNode::Acos(nodes[0].clone()),
                MathFunction::Atan => CalcNode::Atan(nodes[0].clone()),
                MathFunction::Sqrt => CalcNode::Sqrt(nodes[0].clone()),
                _ => CalcNode::Exp(nodes[0].clone()),
            })
        }
        MathFunction::Atan2 | MathFunction::Pow | MathFunction::Mod | MathFunction::Rem | MathFunction::Progress => {
            let count = if function == MathFunction::Progress { 3 } else { 2 };
            let nodes = parse_fixed_arguments(&arguments, count, context)?;
            // INTEROP: In conic gradient stops, Chromium and Firefox reject atan2() and progress() with
            //          mismatched angles and percentages. Compare their types before resolving percentages.
            let check_angles = percentages_resolve_as == Some(VALUE_TYPE_ANGLE)
                && matches!(function, MathFunction::Atan2 | MathFunction::Progress);
            let argument_basis = if check_angles { None } else { percentages_resolve_as };
            let types = nodes
                .iter()
                .map(|node| argument_type(node, argument_basis))
                .collect::<Result<Vec<_>>>()?;
            if check_angles && !types.iter().all(|ty| accepts_number(ty, percentages_resolve_as)) {
                let first = &types[0];
                if types[1..].iter().any(|ty| {
                    ty.percent_hint != first.percent_hint || ty.matches_percentage() != first.matches_percentage()
                }) {
                    return Err(CalcParseError::Invalid);
                }
            }
            match function {
                MathFunction::Atan2 => {
                    if !types.iter().all(accepts_dimension_or_percentage) {
                        return Err(CalcParseError::Invalid);
                    }
                    // https://drafts.csswg.org/css-values-4/#funcdef-atan2
                    // A and B can resolve to any <number>, <dimension>, or <percentage>, but must have a consistent type
                    // or else the function is invalid.
                    // NB: Check the percentage basis before atan2() turns its arguments into an angle.
                    let input_type = require_consistent(&types)?;
                    if let Some(hint) = input_type.percent_hint
                        && percentages_resolve_as.and_then(base_type_from_value_type) != Some(hint)
                    {
                        return Err(CalcParseError::Invalid);
                    }
                }
                MathFunction::Pow => {
                    if !types
                        .iter()
                        .all(|numeric_type| accepts_number(numeric_type, percentages_resolve_as))
                    {
                        return Err(CalcParseError::Invalid);
                    }
                    require_consistent(&types)?;
                }
                MathFunction::Mod | MathFunction::Rem | MathFunction::Progress => {
                    if !types.iter().all(accepts_dimension_or_percentage) {
                        return Err(CalcParseError::Invalid);
                    }
                    require_consistent(&types)?;
                }
                _ => unreachable!(),
            }
            Arc::new(match function {
                MathFunction::Atan2 => CalcNode::Atan2 {
                    y: nodes[0].clone(),
                    x: nodes[1].clone(),
                },
                MathFunction::Progress => CalcNode::Progress {
                    no_clamp: progress_no_clamp,
                    progress: nodes[0].clone(),
                    from: nodes[1].clone(),
                    to: nodes[2].clone(),
                },
                MathFunction::Pow => CalcNode::Pow {
                    base: nodes[0].clone(),
                    exponent: nodes[1].clone(),
                },
                MathFunction::Mod => CalcNode::Mod {
                    value: nodes[0].clone(),
                    modulus: nodes[1].clone(),
                },
                _ => CalcNode::Rem {
                    value: nodes[0].clone(),
                    divisor: nodes[1].clone(),
                },
            })
        }
        MathFunction::Clamp => {
            if arguments.len() != 3 {
                return Err(CalcParseError::Invalid);
            }
            // https://drafts.csswg.org/css-values-4/#funcdef-clamp
            // Either the min or max calculations (or even both) can instead be the keyword none, which indicates
            // the value is not clamped from that side.
            let parse_bound = |values: &[ComponentValue]| {
                let mut significant = values.iter().filter(|value| !value.is_whitespace());
                if significant
                    .next()
                    .and_then(ComponentValue::ident)
                    .is_some_and(|ident| equals_ascii_case_insensitive(ident, b"none"))
                    && significant.next().is_none()
                {
                    Ok(None)
                } else {
                    parse_argument(values, context).map(Some)
                }
            };
            let min = parse_bound(arguments[0])?;
            let center = parse_argument(arguments[1], context)?;
            let max = parse_bound(arguments[2])?;
            let types = min
                .iter()
                .chain(std::iter::once(&center))
                .chain(max.iter())
                .map(|node| argument_type(node, percentages_resolve_as))
                .collect::<Result<Vec<_>>>()?;
            if !types.iter().all(accepts_dimension_or_percentage) {
                return Err(CalcParseError::Invalid);
            }
            require_consistent(&types)?;
            Arc::new(CalcNode::Clamp { min, center, max })
        }
        MathFunction::Log => {
            if !(1..=2).contains(&arguments.len()) {
                return Err(CalcParseError::Invalid);
            }
            let mut nodes = arguments
                .iter()
                .map(|argument| parse_argument(argument, context))
                .collect::<Result<Vec<_>>>()?;
            if nodes.len() == 1 {
                nodes.push(parse_calc_keyword(&"e".encode_utf16().collect::<Vec<_>>(), context)?);
            }
            let types = nodes
                .iter()
                .map(|node| argument_type(node, percentages_resolve_as))
                .collect::<Result<Vec<_>>>()?;
            if !types
                .iter()
                .all(|numeric_type| accepts_number(numeric_type, percentages_resolve_as))
            {
                return Err(CalcParseError::Invalid);
            }
            require_same(&types)?;
            Arc::new(CalcNode::Log {
                value: nodes[0].clone(),
                base: nodes[1].clone(),
            })
        }
        MathFunction::Round => {
            let (strategy, arguments) = match parse_rounding_strategy(arguments[0]) {
                Some(strategy) => (strategy, &arguments[1..]),
                None => (CalcRoundingStrategy::Nearest, arguments.as_slice()),
            };

            if !(1..=2).contains(&arguments.len()) {
                return Err(CalcParseError::Invalid);
            }

            let mut nodes = arguments
                .iter()
                .map(|argument| parse_argument(argument, context))
                .collect::<Result<Vec<_>>>()?;

            // https://drafts.csswg.org/css-values-4/#funcdef-round
            // If the type of A matches <number>, then B may be omitted, and defaults to 1.
            // NB: We add the default interval of 1 if it is omitted and let the later type check reject the non-number
            //     A argument case.
            if nodes.len() == 1 {
                nodes.push(Arc::new(CalcNode::Numeric(CalcNumericValue::Number {
                    value: 1.0,
                    number_type: 0,
                })));
            }

            let types = nodes
                .iter()
                .map(|node| argument_type(node, percentages_resolve_as))
                .collect::<Result<Vec<_>>>()?;
            if !types.iter().all(accepts_dimension_or_percentage) {
                return Err(CalcParseError::Invalid);
            }
            require_consistent(&types)?;
            Arc::new(CalcNode::Round {
                strategy,
                value: nodes[0].clone(),
                interval: nodes[1].clone(),
            })
        }
        MathFunction::Random => parse_random(&arguments, context)?,
        MathFunction::Calc => unreachable!(),
    };
    simplify_parsed_calculation(root, percentages_resolve_as)
        .map(|(root, _)| root)
        .ok_or(CalcParseError::Invalid)
}

fn parse_rounding_strategy(values: &[ComponentValue]) -> Option<CalcRoundingStrategy> {
    let mut values = values.iter().filter(|value| !value.is_whitespace());
    let identifier = values.next()?.ident()?;
    if values.next().is_some() {
        return None;
    }
    if equals_ascii_case_insensitive(identifier, b"down") {
        Some(CalcRoundingStrategy::Down)
    } else if equals_ascii_case_insensitive(identifier, b"nearest") {
        Some(CalcRoundingStrategy::Nearest)
    } else if equals_ascii_case_insensitive(identifier, b"to-zero") {
        Some(CalcRoundingStrategy::ToZero)
    } else if equals_ascii_case_insensitive(identifier, b"up") {
        Some(CalcRoundingStrategy::Up)
    } else {
        None
    }
}

fn random_auto_name(context: CalcParserContext, index: usize) -> CssString {
    let name = format!("{} {index}", property_name(context.property));
    CssString::from_utf16(&name.encode_utf16().collect::<Vec<_>>())
}

fn parse_random_value_sharing(
    argument: &[ComponentValue],
    context: CalcParserContext,
    auto_name: CssString,
) -> Result<Option<StyleValueData>> {
    let values = argument
        .iter()
        .filter(|value| !value.is_whitespace())
        .collect::<Vec<_>>();
    if values
        .first()
        .and_then(|value| value.ident())
        .is_some_and(|identifier| equals_ascii_case_insensitive(identifier, b"fixed"))
    {
        let [_, fixed] = values.as_slice() else {
            return Err(CalcParseError::Invalid);
        };
        let fixed_value = match fixed.kind {
            ComponentKind::Token(ParserTokenKind::Number { value, .. }) if (0.0..=0.999999).contains(&value) => {
                StyleValueData::Number { value }
            }
            ComponentKind::Function { ref name, ref values } if math_function_from_name(name).is_some() => {
                let parse_context = context.parse_context.ok_or(CalcParseError::NotHandled)?;
                parse_calculated_numeric_value_with_ranges(
                    parse_context,
                    context.property,
                    VALUE_TYPE_NUMBER,
                    None,
                    NumericRange::new(0.0, 0.999999),
                    name,
                    values,
                )
                .ok_or(CalcParseError::Invalid)?
            }
            _ => return Err(CalcParseError::Invalid),
        };
        return Ok(Some(StyleValueData::RandomValueSharing(StyleValueBox::new(
            RandomValueSharingPayload {
                fixed_value: RetainedStyleValueData::from_owned(fixed_value),
                is_auto: false,
                has_name: false,
                name: CssString::none(),
                element_shared: false,
            },
        ))));
    }

    let mut has_explicit_auto = false;
    let mut dashed_ident = None;
    let mut element_shared = false;
    for value in values {
        let Some(identifier) = value.ident() else {
            return Ok(None);
        };
        if identifier.starts_with(&[u16::from(b'-'), u16::from(b'-')]) {
            if has_explicit_auto || dashed_ident.is_some() {
                return Err(CalcParseError::Invalid);
            }
            dashed_ident = Some(CssString::from_utf16(identifier));
        } else if equals_ascii_case_insensitive(identifier, b"auto") {
            if has_explicit_auto || dashed_ident.is_some() {
                return Err(CalcParseError::Invalid);
            }
            has_explicit_auto = true;
        } else if equals_ascii_case_insensitive(identifier, b"element-shared") {
            if element_shared {
                return Err(CalcParseError::Invalid);
            }
            element_shared = true;
        } else {
            return Ok(None);
        }
    }
    if !has_explicit_auto && dashed_ident.is_none() && !element_shared {
        return Ok(None);
    }
    let (is_auto, name) = dashed_ident.map_or((true, auto_name), |name| (false, name));
    Ok(Some(StyleValueData::RandomValueSharing(StyleValueBox::new(
        RandomValueSharingPayload {
            fixed_value: RetainedStyleValueData::none(),
            is_auto,
            has_name: true,
            name,
            element_shared,
        },
    ))))
}

fn parse_random(arguments: &[&[ComponentValue]], context: CalcParserContext) -> Result<Arc<CalcNode>> {
    let Some(random_function_index) = context.random_function_index.filter(|_| context.allow_random_functions) else {
        return Err(CalcParseError::NotHandled);
    };
    let index = random_function_index.get();
    random_function_index.set(index + 1);
    let auto_name = random_auto_name(context, index);
    let explicit_sharing = arguments
        .first()
        .map(|argument| parse_random_value_sharing(argument, context, auto_name.clone()))
        .transpose()?
        .flatten();
    let calculation_arguments = if explicit_sharing.is_some() {
        &arguments[1..]
    } else {
        arguments
    };
    if !(2..=3).contains(&calculation_arguments.len()) {
        return Err(CalcParseError::Invalid);
    }
    let nodes = calculation_arguments
        .iter()
        .map(|argument| parse_argument(argument, context))
        .collect::<Result<Vec<_>>>()?;
    let types = nodes
        .iter()
        .map(|node| argument_type(node, context.percentages_resolve_as))
        .collect::<Result<Vec<_>>>()?;
    if !types.iter().all(accepts_dimension_or_percentage) {
        return Err(CalcParseError::Invalid);
    }
    require_consistent(&types)?;
    let sharing = explicit_sharing.unwrap_or(StyleValueData::RandomValueSharing(StyleValueBox::new(
        RandomValueSharingPayload {
            fixed_value: RetainedStyleValueData::none(),
            is_auto: true,
            has_name: true,
            name: auto_name,
            element_shared: false,
        },
    )));
    Ok(Arc::new(CalcNode::Random {
        min: nodes[0].clone(),
        max: nodes[1].clone(),
        step: nodes.get(2).cloned(),
        sharing: RetainedStyleValueData::from_owned(sharing),
    }))
}

pub(crate) fn parse_a_calculation(values: &[ComponentValue], context: CalcParserContext) -> Result<Arc<CalcNode>> {
    CalculationParser::new(values, context).parse()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::css_tokenizer::tokenize_for_parser;
    use crate::css::parser::component_value::consume_a_list_of_component_values;

    fn parse(source: &str, percentages_resolve_as: Option<u8>) -> Result<Arc<CalcNode>> {
        let values = consume_a_list_of_component_values(tokenize_for_parser(source.as_bytes())).unwrap();
        let (name, values) = values[0].function().unwrap();
        parse_a_calc_function_node(name, values, CalcParserContext::for_test(percentages_resolve_as))
    }

    #[test]
    fn parses_and_simplifies_calc_operators() {
        let node = parse("calc(1 + 2 * 3)", None).unwrap();
        assert!(matches!(
            &*node,
            CalcNode::Numeric(CalcNumericValue::Number { value: 7.0, .. })
        ));
        assert!(parse("calc(1 + * 2)", None).is_err());

        let node = parse("calc(1px / 1px * 10em * infinity)", Some(25)).unwrap();
        let CalcNode::Product(children) = &*node else {
            panic!("unresolved length product should remain a product");
        };
        assert_eq!(children.len(), 2);
    }

    #[test]
    fn sums_require_whitespace_on_both_sides_of_the_operator() {
        for source in [
            "calc(1px/**/+/**/2px)",
            "calc(1px+ 2px)",
            "calc(1px -/**/2px)",
            "min(1px, (3px)/**/- 1px)",
        ] {
            assert!(parse(source, None).is_err(), "{source}");
        }
        for source in [
            "calc(1px /**/+/**/ 2px)",
            "calc( 3px - 1px )",
            "calc(2*3px/2)",
            "calc(1px + -2px)",
        ] {
            assert!(parse(source, None).is_ok(), "{source}");
        }
    }

    #[test]
    fn parses_math_functions_and_checks_types() {
        for source in [
            "min(1px, 2px)",
            "clamp(1%, 2%, 3%)",
            "round(up, 7px, 2px)",
            "sin(90deg)",
            "atan2(1px, 2px)",
            "pow(2, 3)",
            "hypot(3px, 4px)",
            "log(8, 2)",
            "mod(7px, 4px)",
            "progress(no-clamp 1px, 0px, 2px)",
        ] {
            assert!(parse(source, Some(25)).is_ok(), "{source}");
        }
        assert!(parse("min(1px, 2s)", None).is_err());
        assert!(parse("sin(1px)", None).is_err());
    }

    #[test]
    fn defers_non_math_functions_inside_calculations() {
        assert!(matches!(
            parse("calc(anchor-size(width) + 1px)", None),
            Err(CalcParseError::NotHandled)
        ));
    }

    #[test]
    fn parses_random_sharing_and_advances_the_function_index() {
        let values =
            consume_a_list_of_component_values(tokenize_for_parser(b"random(element-shared, 1px, 3px)")).unwrap();
        let (name, values) = values[0].function().unwrap();
        let random_function_index = RandomFunctionIndex::new(4);
        let context = CalcParserContext {
            percentages_resolve_as: None,
            allow_percentages: true,
            property: 1,
            random_function_index: Some(&random_function_index),
            allowed_color_channels: 0,
            allow_size_keyword: false,
            allow_random_functions: true,
            parse_context: None,
        };
        let parsed = parse_a_calc_function_node(name, values, context).unwrap();
        assert!(matches!(&*parsed, CalcNode::Random { .. }));
        assert_eq!(random_function_index.get(), 5);
    }
}
