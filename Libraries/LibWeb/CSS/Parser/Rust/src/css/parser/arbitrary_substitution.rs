/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::css::css_tokenizer::ParserTokenKind;
use crate::css::parser::component_value::{ComponentKind, ComponentValue, trim_whitespace};
use crate::css::parser::syntax::{SyntaxNode, equals_ascii, parse_syntax_values};
use crate::css::parser::value_parser::equals_ascii_case_insensitive;
use std::collections::HashSet;

include!(concat!(env!("OUT_DIR"), "/environment_variables_generated.rs"));

pub fn environment_variable(name: &[u16]) -> Option<(usize, &'static str)> {
    ENVIRONMENT_VARIABLES
        .iter()
        .find(|(known_name, _, _)| equals_ascii(name, known_name.as_bytes()))
        .map(|&(_, dimension_count, value_type)| (dimension_count, value_type))
}

pub fn single_css_wide_keyword(tokens: &[ComponentValue]) -> Option<&[u16]> {
    let [value] = trim_whitespace(tokens) else {
        return None;
    };
    let keyword = value.ident()?;
    (equals_ascii_case_insensitive(keyword, b"inherit")
        || equals_ascii_case_insensitive(keyword, b"initial")
        || equals_ascii_case_insensitive(keyword, b"unset")
        || equals_ascii_case_insensitive(keyword, b"revert")
        || equals_ascii_case_insensitive(keyword, b"revert-layer")
        || equals_ascii_case_insensitive(keyword, b"revert-rule"))
    .then_some(keyword)
}

pub enum AttrSyntax {
    Omitted,
    RawString,
    Number,
    Unit(Vec<u16>),
    Syntax(SyntaxNode),
}

pub enum AttrSyntaxParseFailure {
    SyntaxOmitted,
    SyntaxSpecified,
}

pub fn parse_attr_syntax(tokens: &[ComponentValue]) -> Result<(Vec<u16>, AttrSyntax), AttrSyntaxParseFailure> {
    // INTEROP: As in Firefox and WebKit, an explicit empty namespace
    //          prefix selects the same attribute as an unprefixed name.
    let tokens = match trim_whitespace(tokens) {
        [separator, rest @ ..] if separator.is_delim(b'|') => rest,
        tokens => tokens,
    };
    let Some(name) = tokens.first().and_then(ComponentValue::ident) else {
        return Err(AttrSyntaxParseFailure::SyntaxOmitted);
    };
    Ok((name.to_vec(), parse_attr_type(trim_whitespace(&tokens[1..]))?))
}

fn parse_attr_type(rest: &[ComponentValue]) -> Result<AttrSyntax, AttrSyntaxParseFailure> {
    if rest.is_empty() {
        return Ok(AttrSyntax::Omitted);
    }
    // https://drafts.csswg.org/css-values-5/#replace-an-attr-function
    // NB: A type that is written but invalid is not omitted, so with no fallback the attr() is invalid rather than an
    //     empty string.
    if let Some(syntax) = rest[0].ident() {
        let syntax = if equals_ascii_case_insensitive(syntax, b"raw-string") {
            AttrSyntax::RawString
        } else if equals_ascii_case_insensitive(syntax, b"number") {
            AttrSyntax::Number
        } else if crate::css::parser::value_parser::is_dimension_unit(syntax) {
            AttrSyntax::Unit(syntax.to_vec())
        } else {
            return Err(AttrSyntaxParseFailure::SyntaxSpecified);
        };
        if rest.len() != 1 {
            return Err(AttrSyntaxParseFailure::SyntaxSpecified);
        }
        return Ok(syntax);
    }
    if rest[0].is_delim(b'%') {
        if rest.len() != 1 {
            return Err(AttrSyntaxParseFailure::SyntaxSpecified);
        }
        return Ok(AttrSyntax::Unit(vec![u16::from(b'%')]));
    }
    if let Some((function, values)) = rest[0].function()
        && equals_ascii_case_insensitive(function, b"type")
    {
        let Some(syntax) = parse_syntax_values(values, false) else {
            return Err(AttrSyntaxParseFailure::SyntaxSpecified);
        };
        if rest.len() != 1 {
            return Err(AttrSyntaxParseFailure::SyntaxSpecified);
        }
        return Ok(AttrSyntax::Syntax(syntax));
    }
    Err(AttrSyntaxParseFailure::SyntaxSpecified)
}

pub(crate) fn literal_attr_arguments_are_valid(values: &[ComponentValue]) -> bool {
    let comma = values.iter().position(ComponentValue::is_comma).unwrap_or(values.len());
    let first_argument = trim_whitespace(&values[..comma]);
    if contains_arbitrary_substitution_function(first_argument) {
        return true;
    }
    // https://drafts.csswg.org/css-values-5/#attr-notation
    // INTEROP: Chrome and Firefox reject malformed literal names and types at parse time,
    //          rather than using the replacement algorithm's fallback. Defer substituted arguments.
    // NB: Namespace components cannot contain intervening whitespace.
    let name_end = if first_argument.first().is_some_and(|value| value.is_delim(b'|')) {
        2
    } else if first_argument.first().and_then(ComponentValue::ident).is_some() {
        if first_argument.get(1).is_some_and(|value| value.is_delim(b'|')) {
            3
        } else {
            1
        }
    } else {
        return false;
    };
    if first_argument
        .get(name_end - 1)
        .and_then(ComponentValue::ident)
        .is_none()
    {
        return false;
    }
    let attr_type = trim_whitespace(&first_argument[name_end..]);
    // NB: An unknown unit identifier is grammatically valid and uses the computed-value fallback.
    (attr_type.len() == 1 && attr_type[0].ident().is_some()) || parse_attr_type(attr_type).is_ok()
}

#[derive(Clone, Copy)]
pub enum ArbitrarySubstitutionFunction {
    Attr,
    DashedFunction,
    Env,
    Ident,
    If,
    Inherit,
    RandomItem,
    Var,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SubstitutionFunctionsPresence {
    pub attr: bool,
    pub dashed_function: bool,
    pub env: bool,
    pub ident: bool,
    pub if_: bool,
    pub inherit: bool,
    pub random_item: bool,
    pub var: bool,
}

impl SubstitutionFunctionsPresence {
    pub fn has_any(self) -> bool {
        self.attr
            || self.dashed_function
            || self.env
            || self.ident
            || self.if_
            || self.inherit
            || self.random_item
            || self.var
    }
}

pub fn arbitrary_substitution_function(name: &[u16]) -> Option<ArbitrarySubstitutionFunction> {
    if equals_ascii_case_insensitive(name, b"attr") {
        return Some(ArbitrarySubstitutionFunction::Attr);
    }
    if name.starts_with(&[u16::from(b'-'), u16::from(b'-')]) {
        return Some(ArbitrarySubstitutionFunction::DashedFunction);
    }
    if equals_ascii_case_insensitive(name, b"env") {
        return Some(ArbitrarySubstitutionFunction::Env);
    }
    if equals_ascii_case_insensitive(name, b"ident") {
        return Some(ArbitrarySubstitutionFunction::Ident);
    }
    if equals_ascii_case_insensitive(name, b"if") {
        return Some(ArbitrarySubstitutionFunction::If);
    }
    if equals_ascii_case_insensitive(name, b"inherit") {
        return Some(ArbitrarySubstitutionFunction::Inherit);
    }
    if equals_ascii_case_insensitive(name, b"random-item") {
        return Some(ArbitrarySubstitutionFunction::RandomItem);
    }
    if equals_ascii_case_insensitive(name, b"var") {
        return Some(ArbitrarySubstitutionFunction::Var);
    }
    None
}

/// Stops at the first arbitrary substitution function.
/// Does not validate argument syntax: a matching function with invalid arguments still returns true.
pub fn contains_arbitrary_substitution_function(values: &[ComponentValue]) -> bool {
    values.iter().any(|value| match &value.kind {
        ComponentKind::Function { name, values } => {
            arbitrary_substitution_function(name).is_some() || contains_arbitrary_substitution_function(values)
        }
        ComponentKind::SimpleBlock { values, .. } => contains_arbitrary_substitution_function(values),
        ComponentKind::Token(_) => false,
    })
}

/// Whether the values call `attr()`.
pub fn contains_attr_function(values: &[ComponentValue]) -> bool {
    values.iter().any(|value| match &value.kind {
        ComponentKind::Function { name, values } => {
            matches!(
                arbitrary_substitution_function(name),
                Some(ArbitrarySubstitutionFunction::Attr)
            ) || contains_attr_function(values)
        }
        ComponentKind::SimpleBlock { values, .. } => contains_attr_function(values),
        ComponentKind::Token(_) => false,
    })
}

#[derive(Clone, Copy)]
enum EndToken {
    Colon,
    Comma,
}

fn is_end_token(value: &ComponentValue, end_token: EndToken) -> bool {
    match end_token {
        EndToken::Colon => value.is_colon(),
        EndToken::Comma => value.is_comma(),
    }
}

fn nested_declaration_value_is_valid(values: &[ComponentValue]) -> bool {
    let mut position = 0;
    consume_declaration_value(values, &mut position, None, true, false);
    position == values.len()
}

// https://drafts.csswg.org/css-syntax/#typedef-declaration-value
fn consume_declaration_value(
    values: &[ComponentValue],
    position: &mut usize,
    end_token: Option<EndToken>,
    nested: bool,
    disallow_top_level_curly_blocks: bool,
) {
    while let Some(value) = values.get(*position) {
        let valid = match &value.kind {
            ComponentKind::Function { values, .. } => nested_declaration_value_is_valid(values),
            ComponentKind::SimpleBlock { opening, values } => {
                if !nested && disallow_top_level_curly_blocks && matches!(opening, ParserTokenKind::OpenCurly) {
                    false
                } else {
                    nested_declaration_value_is_valid(values)
                }
            }
            ComponentKind::Token(token) => match token {
                ParserTokenKind::EndOfFile
                | ParserTokenKind::BadString
                | ParserTokenKind::BadUrl
                | ParserTokenKind::Function(_)
                | ParserTokenKind::OpenCurly
                | ParserTokenKind::OpenParen
                | ParserTokenKind::OpenSquare
                | ParserTokenKind::CloseCurly
                | ParserTokenKind::CloseParen
                | ParserTokenKind::CloseSquare => false,
                ParserTokenKind::Semicolon => nested,
                ParserTokenKind::Delim(value) if *value == u32::from(b'!') => nested,
                _ => nested || !end_token.is_some_and(|end_token| is_end_token(value, end_token)),
            },
        };
        if !valid {
            break;
        }
        *position += 1;
    }
}

fn consume_declaration_value_as_span(
    values: &[ComponentValue],
    position: &mut usize,
    end_token: Option<EndToken>,
    disallow_top_level_curly_blocks: bool,
) -> bool {
    let start = *position;
    consume_declaration_value(values, position, end_token, false, disallow_top_level_curly_blocks);
    *position != start
}

fn parse_declaration_value_then_optional_declaration_value(
    values: &[ComponentValue],
    position: &mut usize,
    separator: EndToken,
) -> bool {
    if !consume_declaration_value_as_span(values, position, Some(separator), false) {
        return false;
    }
    if *position == values.len() {
        return matches!(separator, EndToken::Comma);
    }
    if !is_end_token(&values[*position], separator) {
        return false;
    }
    *position += 1;
    consume_declaration_value_as_span(values, position, None, false);
    true
}

fn discard_whitespace(values: &[ComponentValue], position: &mut usize) {
    while values.get(*position).is_some_and(ComponentValue::is_whitespace) {
        *position += 1;
    }
}

fn parse_dashed_function_argument(values: &[ComponentValue], position: &mut usize) -> bool {
    let saved_position = *position;
    discard_whitespace(values, position);
    if let Some(ComponentValue {
        kind:
            ComponentKind::SimpleBlock {
                opening: ParserTokenKind::OpenCurly,
                values: block_values,
            },
        ..
    }) = values.get(*position)
    {
        let mut block_position = 0;
        discard_whitespace(block_values, &mut block_position);
        if consume_declaration_value_as_span(block_values, &mut block_position, None, false)
            && block_position == block_values.len()
        {
            *position += 1;
            return true;
        }
    }
    *position = saved_position;
    consume_declaration_value_as_span(values, position, Some(EndToken::Comma), true)
}

// This mirrors parse_according_to_argument_grammar() in
// CSS/Parser/ArbitrarySubstitutionFunctions.cpp.
/// The argument of a substitution function before its first comma, without the whitespace around it.
pub(super) fn first_argument(values: &[ComponentValue]) -> &[ComponentValue] {
    let comma = values.iter().position(ComponentValue::is_comma).unwrap_or(values.len());
    crate::css::parser::component_value::trim_whitespace(&values[..comma])
}

// https://drafts.csswg.org/css-variables-1/#using-variables
// var() = var( <custom-property-name> , <declaration-value>? )
// AD-HOC: The argument grammar of var() takes any <declaration-value> as the name, which only the replacement algorithm
//         checks, at computed-value time. A name that isn't a <custom-property-name> makes the declaration invalid at
//         parse time instead, so that a var() with a typo in it doesn't override an earlier declaration. A name that
//         ident() builds is only checked at computed-value time.
// FIXME: Remove this check, and the one for env() below, once checking the name only at substitution time, as the
//        argument grammar does, is web-compatible.
fn names_a_custom_property(values: &[ComponentValue]) -> bool {
    let name = first_argument(values);
    let [name] = name else {
        return false;
    };
    if let Some((function, _)) = name.function() {
        return matches!(
            arbitrary_substitution_function(function),
            Some(ArbitrarySubstitutionFunction::Ident)
        );
    }
    name.ident()
        .is_some_and(|ident| ident.len() > 2 && ident[0] == b'-' as u16 && ident[1] == b'-' as u16)
}

// https://drafts.csswg.org/css-env-1/#env-function
// env() = env( <custom-ident> <integer [0,inf]>*, <declaration-value>? )
// INTEROP: Chromium, Firefox and WebKit accept any identifier as the name, including CSS-wide keywords and default.
pub fn parse_environment_variable_name(values: &[ComponentValue]) -> Option<(&[u16], &[ComponentValue])> {
    let (name, indices) = values.split_first()?;
    let name = name.ident()?;
    let indices = trim_whitespace(indices);
    indices
        .iter()
        .filter(|value| !value.is_whitespace())
        .all(|value| {
            matches!(
                value.kind,
                ComponentKind::Token(ParserTokenKind::Number {
                    value,
                    number_type: crate::css::css_tokenizer::CssNumberType::Integer
                        | crate::css::css_tokenizer::CssNumberType::IntegerWithExplicitSign,
                }) if value >= 0.0
            )
        })
        .then_some((name, indices))
}

pub fn arguments_are_valid(function: ArbitrarySubstitutionFunction, values: &[ComponentValue]) -> bool {
    let mut position = 0;
    match function {
        ArbitrarySubstitutionFunction::Attr => {
            parse_declaration_value_then_optional_declaration_value(values, &mut position, EndToken::Comma)
                && position == values.len()
                && literal_attr_arguments_are_valid(values)
        }
        ArbitrarySubstitutionFunction::Env => {
            parse_declaration_value_then_optional_declaration_value(values, &mut position, EndToken::Comma)
                && position == values.len()
                && parse_environment_variable_name(first_argument(values)).is_some()
        }
        // https://drafts.csswg.org/css-values-5/#ident
        // <ident-args> = ident( <declaration-value> )
        ArbitrarySubstitutionFunction::Ident => {
            discard_whitespace(values, &mut position);
            consume_declaration_value_as_span(values, &mut position, Some(EndToken::Comma), true)
                && position == values.len()
        }
        ArbitrarySubstitutionFunction::Inherit => {
            parse_declaration_value_then_optional_declaration_value(values, &mut position, EndToken::Comma)
                && position == values.len()
        }
        // https://drafts.csswg.org/css-values-5/#random-item
        // <random-item-args> = random-item( <declaration-value>, [ <declaration-value>? ]# )
        ArbitrarySubstitutionFunction::RandomItem => {
            if !parse_dashed_function_argument(values, &mut position) {
                return false;
            }
            discard_whitespace(values, &mut position);
            let mut item_count = 0;
            while position < values.len() {
                if !values[position].is_comma() {
                    return false;
                }
                position += 1;
                item_count += 1;
                discard_whitespace(values, &mut position);
                if position == values.len() || values[position].is_comma() {
                    continue;
                }
                if !parse_dashed_function_argument(values, &mut position) {
                    return false;
                }
                discard_whitespace(values, &mut position);
            }
            item_count != 0
        }
        ArbitrarySubstitutionFunction::Var => {
            parse_declaration_value_then_optional_declaration_value(values, &mut position, EndToken::Comma)
                && position == values.len()
                && names_a_custom_property(values)
        }
        ArbitrarySubstitutionFunction::DashedFunction => {
            discard_whitespace(values, &mut position);
            if position == values.len() {
                return true;
            }
            if !parse_dashed_function_argument(values, &mut position) {
                return false;
            }
            discard_whitespace(values, &mut position);
            while position < values.len() {
                if !values[position].is_comma() {
                    return false;
                }
                position += 1;
                discard_whitespace(values, &mut position);
                if !parse_dashed_function_argument(values, &mut position) {
                    return false;
                }
                discard_whitespace(values, &mut position);
            }
            true
        }
        ArbitrarySubstitutionFunction::If => {
            discard_whitespace(values, &mut position);
            let mut branch_count = 0;
            while position < values.len() {
                if !parse_declaration_value_then_optional_declaration_value(values, &mut position, EndToken::Colon) {
                    return false;
                }
                branch_count += 1;
                if !values
                    .get(position)
                    .is_some_and(|value| matches!(value.kind, ComponentKind::Token(ParserTokenKind::Semicolon)))
                {
                    break;
                }
                position += 1;
                discard_whitespace(values, &mut position);
            }
            branch_count != 0 && position == values.len()
        }
    }
}

pub(crate) fn arguments_are_valid_for_ffi(function: u8, values: &[ComponentValue]) -> bool {
    let function = match function {
        0 => ArbitrarySubstitutionFunction::Attr,
        1 => ArbitrarySubstitutionFunction::DashedFunction,
        2 => ArbitrarySubstitutionFunction::Env,
        3 => ArbitrarySubstitutionFunction::If,
        4 => ArbitrarySubstitutionFunction::Inherit,
        5 => ArbitrarySubstitutionFunction::Var,
        _ => return false,
    };
    arguments_are_valid(function, values)
}

fn collect_presence_from_value(value: &ComponentValue, presence: &mut SubstitutionFunctionsPresence) -> Result<(), ()> {
    let nested_values = match &value.kind {
        ComponentKind::Function { name, values } => {
            if let Some(function) = arbitrary_substitution_function(name) {
                if !arguments_are_valid(function, values) {
                    return Err(());
                }
                match function {
                    ArbitrarySubstitutionFunction::Attr => presence.attr = true,
                    ArbitrarySubstitutionFunction::DashedFunction => presence.dashed_function = true,
                    ArbitrarySubstitutionFunction::Env => presence.env = true,
                    ArbitrarySubstitutionFunction::Ident => presence.ident = true,
                    ArbitrarySubstitutionFunction::If => presence.if_ = true,
                    ArbitrarySubstitutionFunction::Inherit => presence.inherit = true,
                    ArbitrarySubstitutionFunction::RandomItem => presence.random_item = true,
                    ArbitrarySubstitutionFunction::Var => presence.var = true,
                }
            }
            values.as_ref()
        }
        ComponentKind::SimpleBlock { values, .. } => values.as_ref(),
        ComponentKind::Token(_) => return Ok(()),
    };
    collect_arbitrary_substitution_function_presence(nested_values, presence)
}

#[expect(
    clippy::result_unit_err,
    reason = "invalid substitution functions invalidate the declaration"
)]
pub fn collect_arbitrary_substitution_function_presence(
    values: &[ComponentValue],
    presence: &mut SubstitutionFunctionsPresence,
) -> Result<(), ()> {
    for value in values {
        collect_presence_from_value(value, presence)?;
    }
    Ok(())
}

/// The attribute names the `attr()`s a document holds can read, ASCII-lowercased, or every name
/// once one computes its name. The document's host copies an attribute's value text only for names
/// a selector or this set can read, and backfills its elements when the set grows.
#[derive(Default)]
pub struct AttrNamesRead {
    any_name: bool,
    names: HashSet<Box<[u16]>>,
    generation: u64,
}

impl AttrNamesRead {
    /// Grows with every name an `attr()` can newly read.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Whether an `attr()` may read an attribute with this local name.
    pub fn may_read(&self, local_name: &[u16]) -> bool {
        self.any_name || self.names.contains(ascii_lowercase(local_name).as_slice())
    }

    /// Record what the `attr()` functions of a declared value can read.
    pub fn note(&mut self, values: &[ComponentValue]) {
        let mut names = Vec::new();
        let mut any_name = false;
        collect_attr_names_read(values, &mut names, &mut any_name);
        let mut grew = any_name && !self.any_name;
        self.any_name |= any_name;
        for name in names {
            grew |= self.names.insert(name.into_boxed_slice());
        }
        if grew {
            self.generation += 1;
        }
    }

    pub fn include(&mut self, other: &Self) {
        let count = self.names.len();
        self.names.extend(other.names.iter().cloned());
        if self.names.len() != count || (other.any_name && !self.any_name) {
            self.generation += 1;
        }
        self.any_name |= other.any_name;
    }

    /// The bytes the names hold on the heap.
    pub fn heap_size(&self) -> usize {
        crate::heap_size::set_bytes(&self.names)
            + self.names.iter().map(|name| size_of_val::<[u16]>(name)).sum::<usize>()
    }
}

fn ascii_lowercase(text: &[u16]) -> Vec<u16> {
    text.iter()
        .map(|&unit| {
            if (u16::from(b'A')..=u16::from(b'Z')).contains(&unit) {
                unit + 32
            } else {
                unit
            }
        })
        .collect()
}

// https://drafts.csswg.org/css-values-5/#attr-notation
// attr( <attr-name> <attr-type>? , <declaration-value>?), where <attr-name> = [ <ident-token>? '|' ]? <ident-token>
fn collect_attr_names_read(values: &[ComponentValue], names: &mut Vec<Vec<u16>>, any_name: &mut bool) {
    for value in values {
        let nested = match &value.kind {
            ComponentKind::Function { name, values } => {
                if equals_ascii_case_insensitive(name, b"attr") {
                    let mut position = 0;
                    discard_whitespace(values, &mut position);
                    let first = values.get(position);
                    let mut local = first.and_then(ComponentValue::ident);
                    if first.is_some_and(|first| first.ident().is_some() || first.is_delim(b'*'))
                        && values.get(position + 1).is_some_and(|value| value.is_delim(b'|'))
                    {
                        local = values.get(position + 2).and_then(ComponentValue::ident);
                    } else if first.is_some_and(|first| first.is_delim(b'|')) {
                        local = values.get(position + 1).and_then(ComponentValue::ident);
                    }
                    match local {
                        Some(local) => names.push(ascii_lowercase(local)),
                        // A name that substitution computes can be any name.
                        None => *any_name = true,
                    }
                    // An attr() in the attribute's value can name any attribute.
                    *any_name |= attr_may_substitute_its_value(values);
                }
                values.as_ref()
            }
            ComponentKind::SimpleBlock { values, .. } => values.as_ref(),
            ComponentKind::Token(_) => continue,
        };
        collect_attr_names_read(nested, names, any_name);
    }
}

/// Whether an `attr()` with these arguments may read its attribute with a `type()`, which it names or another function
/// computes, and so substitute in turn what the attribute's value holds.
fn attr_may_substitute_its_value(arguments: &[ComponentValue]) -> bool {
    first_argument(arguments).iter().any(|value| value.function().is_some())
}

/// Whether an `attr()` of a declared value may substitute what its attribute's value holds.
pub fn may_substitute_an_attribute_value(values: &[ComponentValue]) -> bool {
    values.iter().any(|value| match &value.kind {
        ComponentKind::Function { name, values } => {
            equals_ascii_case_insensitive(name, b"attr") && attr_may_substitute_its_value(values)
                || may_substitute_an_attribute_value(values)
        }
        ComponentKind::SimpleBlock { values, .. } => may_substitute_an_attribute_value(values),
        ComponentKind::Token(_) => false,
    })
}

pub(super) fn descriptor_value_is_valid(name: &[u16], values: &[ComponentValue]) -> bool {
    // https://drafts.csswg.org/css-syntax-3/#consume-a-declaration
    // NB: Like a declaration parsed from a stylesheet, a non-custom descriptor can
    //     have a top-level curly block only if it is the entire value.
    let disallow_curly_blocks =
        !crate::css::property_metadata::is_custom_property_name(name) && trim_whitespace(values).len() > 1;
    let mut position = 0;
    consume_declaration_value_as_span(values, &mut position, None, disallow_curly_blocks) && position == values.len()
}

pub fn declaration_value_is_valid(values: &[ComponentValue]) -> bool {
    let mut position = 0;
    consume_declaration_value_as_span(values, &mut position, None, false) && position == values.len()
}

#[cfg(test)]
mod tests {
    use super::{
        SubstitutionFunctionsPresence, collect_arbitrary_substitution_function_presence, collect_attr_names_read,
        declaration_value_is_valid,
    };
    use crate::css::css_tokenizer::tokenize_for_parser;
    use crate::css::parser::component_value::consume_a_list_of_component_values;

    fn attr_names_read(source: &str) -> (Vec<String>, bool) {
        let values = consume_a_list_of_component_values(tokenize_for_parser(source.as_bytes())).unwrap();
        let mut names = Vec::new();
        let mut any_name = false;
        collect_attr_names_read(&values, &mut names, &mut any_name);
        (
            names.iter().map(|name| String::from_utf16_lossy(name)).collect(),
            any_name,
        )
    }

    #[test]
    fn attr_reads_the_names_it_names_and_any_name_through_a_syntax() {
        assert_eq!(
            attr_names_read("attr(Data-Size px)"),
            (vec!["data-size".to_string()], false)
        );
        assert_eq!(
            attr_names_read("attr(*|foo, attr(bar)) var(--x, attr(|baz))"),
            (vec!["foo".to_string(), "bar".to_string(), "baz".to_string()], false)
        );
        // The value read with a syntax is substituted in turn, so it can name any attribute.
        assert_eq!(
            attr_names_read("attr(data-foo type(*))"),
            (vec!["data-foo".to_string()], true)
        );
        // A name that substitution computes can be any name; a type() in the fallback is not a syntax.
        assert!(attr_names_read("attr(var(--name))").1);
        assert!(!attr_names_read("attr(data-foo, type(*))").1);
        assert!(attr_names_read("attr(data-foo var(--type))").1);
    }

    fn collect(source: &str) -> Result<SubstitutionFunctionsPresence, ()> {
        let values = consume_a_list_of_component_values(tokenize_for_parser(source.as_bytes())).unwrap();
        let mut presence = SubstitutionFunctionsPresence::default();
        collect_arbitrary_substitution_function_presence(&values, &mut presence)?;
        Ok(presence)
    }

    #[test]
    fn collects_nested_substitution_function_presence() {
        assert_eq!(
            collect("outer([ATTR(data-x, var(--fallback)) --mix({ value }, env(name))])"),
            Ok(SubstitutionFunctionsPresence {
                attr: true,
                dashed_function: true,
                env: true,
                var: true,
                ..Default::default()
            })
        );
        assert!(collect("random-item(--choice, one, two)").unwrap().random_item);
    }

    #[test]
    fn validates_declaration_value_argument_grammars() {
        for source in [
            "var(--name)",
            "var(--name,)",
            "var( --name ,fallback)",
            "var(ident(\"--\" name))",
            "ident(my \"name\" 3)",
            "random-item(auto, , {a, b}, c)",
            "env(name 0 1, fallback)",
            "attr(data-name type(<string>), fallback)",
            "env(safe-area-inset-top, 0px)",
            "inherit(color, red)",
            "if(style(--flag): one; else: two;)",
            "--mix()",
            "--mix({ value }, fallback)",
        ] {
            assert!(collect(source).is_ok(), "expected valid arguments: {source}");
        }
        for source in [
            "var()",
            "var(,--fallback)",
            "var(--name 0px)",
            "var(name)",
            "var(--)",
            "var(var(--name))",
            "ident()",
            "ident(a, b)",
            "ident(a {})",
            "random-item(auto)",
            "random-item(, a)",
            "random-item(auto, {a, b} c)",
            "env(name 0px)",
            "env(name -1)",
            "env(name 1.5, fallback)",
            "env(\"name\", fallback)",
            "env(1px)",
            "attr(data-name ! invalid)",
            "env(name, fallback ! invalid)",
            "inherit(value; fallback)",
            "if()",
            "if(value)",
            "if(condition: value ! invalid)",
            "--mix(, value)",
            "--mix({})",
            "--mix(value ! invalid)",
        ] {
            assert!(collect(source).is_err(), "expected invalid arguments: {source}");
        }
    }

    #[test]
    fn validates_nested_substitution_functions() {
        assert!(collect("outer(var(--name, env(name)))").is_ok());
        assert!(collect("outer(var(--name, env()))").is_err());
        assert!(collect("var(--name, [attr()])").is_err());
    }

    #[test]
    fn validates_complete_declaration_values() {
        for source in ["value", "function(value; !important)", "{ value; !important }"] {
            let values = consume_a_list_of_component_values(tokenize_for_parser(source.as_bytes())).unwrap();
            assert!(
                declaration_value_is_valid(&values),
                "expected valid declaration value: {source}"
            );
        }
        for source in ["", "value; trailing", "value ! trailing", "url(bad\"url)"] {
            let values = consume_a_list_of_component_values(tokenize_for_parser(source.as_bytes())).unwrap();
            assert!(
                !declaration_value_is_valid(&values),
                "expected invalid declaration value: {source}"
            );
        }
    }
}
