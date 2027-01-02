/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The rules that apply to an element, and the style sheets of a document, as DevTools shows them.

use crate::dom::entry_node::EntryNode;
use std::borrow::Cow;
use std::ffi::c_void;
use std::ops::Range;
use std::rc::Rc;

use ak::{Utf16FlyString, Utf16String, Utf16StringBuilder, Utf16View};

use super::engine_calls::with_engine;
use super::pipeline::matched_rules::RuleSource;
use super::scope_sheets::{FfiScopeSheets, for_each_sheet, style_scope_of};
use super::sheet_input::{host_of, sheet_source};
use super::style_update::has_pending_transaction;
use super::transaction::flush;
use crate::css::cascaded_properties::CascadeOrigin;
use crate::css::css_tokenizer::TokenizerInput;
use crate::css::declaration_block::{
    CssomDeclarationContext, DeclarationBlock, DeclarationBlockHeader, SharedDeclarationBlock,
};
use crate::css::media_list::MediaList;
use crate::css::parser::syntax_parser::{
    Nested, RuleContext, parse_shared_block, preparsed_user_agent_style_sheet_source_text,
};
use crate::css::parser::value_parser::{ParseContext, RandomFunctionIndex};
use crate::css::property_metadata::{
    expanded_longhands_for_shorthand, property_id, property_id_from_name, property_is_inherited, property_is_shorthand,
    property_name,
};
use crate::css::rule::{NativeRule, NativeRuleList, NativeRuleType};
use crate::css::selector_serialization::serialize_selector_ref;
use crate::css::serialize::{SerializationMode, TextSink, serialize_style_value};
use crate::css::static_data::UserAgentStyleSheetKind;
use crate::css::style_sheet::{EditedRule, NativeStyleSheet, NativeStyleSheetFlag};
use crate::css::style_value::StyleValueData;
use crate::css::typed_om::serialize_an_identifier;
use crate::dom::attributes::synchronize_attribute;
use crate::dom::bindings::{OnMainThreadByContract, node};
use crate::dom::cssom_view::forced_read;
use crate::dom::document::begin_layout_read;
use crate::dom::document_shadow_roots::shadow_roots;
use crate::dom::element::{as_element, inline_style_declarations};
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_directory::unique_id;
use crate::dom::node_ref::NodeRef;
use crate::dom::pseudo_element::referenced_element;
use crate::dom::render_state_testing::debug_description;
use crate::dom::selector_query::matches_selector;
use crate::html::presentational_hints::attribute;
use crate::html::style_element::{associated_sheet, is_style_element_class};
use crate::render_state::DocumentHost;
use crate::stage::MayRunScript;
use crate::stage::{MainThread, OnMainThread};

/// Where a style sheet comes from.
/// NB: The first of the values of CSS::StyleSheetIdentifier::Type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum StyleSheetOwnerType {
    StyleElement,
    LinkElement,
    ImportRule,
}

/// What DevTools names a style sheet by.
pub struct StyleSheetIdentifier {
    pub owner_type: StyleSheetOwnerType,
    pub dom_element_unique_id: Option<i64>,
    pub url: Option<Utf16String>,
    pub rule_count: usize,
}

fn style_sheet_identifier(main_thread: &mut MainThread<'_>, sheet: &NativeStyleSheet) -> Option<StyleSheetIdentifier> {
    let mut dom_element_unique_id = None;
    let owner_type = if sheet.parent().is_some() {
        StyleSheetOwnerType::ImportRule
    } else if let Some(node) = sheet.engine.owner_node() {
        dom_element_unique_id = Some(unique_id(main_thread, node));
        if node.class_id() == NodeClassId::HTMLLinkElement {
            StyleSheetOwnerType::LinkElement
        } else {
            if !is_style_element_class(node.class_id()) {
                ak::dbgln!(
                    "Can't identify where style sheet came from; owner node is {}",
                    String::from_utf16_lossy(&debug_description(main_thread, node))
                );
            }
            StyleSheetOwnerType::StyleElement
        }
    } else if sheet.flag(NativeStyleSheetFlag::Inspector) {
        // NB: DevTools itself made the sheet, which has no source to show.
        return None;
    } else {
        // NB: Script constructed the sheet, which no element or URL names.
        return None;
    };

    Some(StyleSheetIdentifier {
        owner_type,
        dom_element_unique_id,
        url: sheet.source().href(),
        rule_count: sheet.rules().len(),
    })
}

/// The text that `sheet` was parsed from, with what DevTools changed since, if it has one.
fn source_text_with_edits(sheet: &NativeStyleSheet) -> Option<Utf16String> {
    let source = sheet.rules().source_text()?;
    let edited_rules = sheet.edited_rules();
    if edited_rules.is_empty() {
        return Some(source);
    }
    let source = source.to_utf16();
    let mut text = Vec::with_capacity(source.len());
    let mut end = 0;
    for (range, replacement) in edits_of_source(&source, &edited_rules) {
        text.extend_from_slice(&source[end..range.start]);
        text.extend_from_slice(&replacement);
        end = range.end;
    }
    text.extend_from_slice(&source[end..]);
    Some(Utf16String::from_utf16(&text))
}

/// The line and column in source_text_with_edits() that `rule` starts at, if it was parsed from the text of `sheet`.
fn position_in_source_text_with_edits(sheet: &NativeStyleSheet, rule: &NativeRule) -> Option<(u32, u32)> {
    let position = sheet.rules().position_in_source_text(rule)?;
    let edited_rules = sheet.edited_rules();
    if edited_rules.is_empty() {
        return Some(position);
    }
    let source = sheet.rules().source_text()?;
    let source = source.to_utf16();
    let start = source_offset_for_line_and_column(&source, position)?;
    let mut before = Vec::with_capacity(start);
    let mut end = 0;
    for (range, replacement) in edits_of_source(&source, &edited_rules) {
        if range.end > start {
            break;
        }
        before.extend_from_slice(&source[end..range.start]);
        before.extend_from_slice(&replacement);
        end = range.end;
    }
    before.extend_from_slice(&source[end..start]);
    Some(line_and_column_at_end(&before))
}

/// The ranges of the text of a sheet that the edits of its rules take the place of, in order.
fn edits_of_source<'a>(source: &[u16], edited_rules: &'a [EditedRule]) -> Vec<(Range<usize>, Cow<'a, [u16]>)> {
    let mut edits = Vec::new();
    for EditedRule {
        position,
        selector,
        text,
    } in edited_rules
    {
        let Some(start) = position.and_then(|position| source_offset_for_line_and_column(source, position)) else {
            continue;
        };
        let Some(block) = declaration_block_range(source, start) else {
            continue;
        };
        let is_space = |unit: &u16| u8::try_from(*unit).is_ok_and(|unit| unit.is_ascii_whitespace());
        if let Some(selector) = selector {
            let prelude = &source[start..block.start - 1];
            let length = prelude
                .iter()
                .rposition(|unit| !is_space(unit))
                .map_or(0, |last| last + 1);
            edits.push((start..start + length, selector.to_utf16()));
        }
        if let Some(text) = text {
            let length = text_before_nested_rules(&source[block.clone()]).len();
            let mut text = text.to_utf16();
            let last = text.iter().rfind(|unit| !is_space(unit));
            if length < block.len() && last.is_some_and(|last| *last != u16::from(b';')) {
                text.to_mut().push(u16::from(b';'));
            }
            edits.push((block.start..block.start + length, text));
        }
    }
    edits.sort_by_key(|(range, _)| range.start);
    edits
}

/// The text of the first sheet that is at `url` among `sheet` and the sheets it imports, if that has one.
fn source_text_of_sheet_at(sheet: &NativeStyleSheet, url: &Utf16String) -> Option<Utf16String> {
    if sheet.source().href().as_ref() == Some(url) {
        return source_text_with_edits(sheet);
    }
    let mut text = None;
    sheet.for_each_loaded_import(|imported| {
        if text.is_none() {
            text = source_text_of_sheet_at(imported, url);
        }
    });
    text
}

/// The text of the style sheet of `document` that DevTools names by its style element, or else by the raw string `url`,
/// if it is not 0. Returns a raw string which the caller takes over, or 0 if there is no such sheet.
///
/// # Safety
///
/// `url` must be a raw string that the caller gives up or 0, and this runs on the document thread, on which no code
/// holds a borrow of a node.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_css_style_sheet_source(
    document: &NodeCell,
    element: Option<&NodeCell>,
    url: usize,
) -> usize {
    // SAFETY: Guaranteed by the caller.
    let cx = unsafe { OnMainThreadByContract::new() };
    let element = element.map(|element| node(cx, element));
    // SAFETY: Guaranteed by the caller.
    let url = (url != 0).then(|| unsafe { Utf16String::from_raw_owned(url) });
    let mut source = None;
    if let Some(element) = element.filter(|element| is_style_element_class(element.class_id())) {
        source = associated_sheet(element).and_then(|sheet| source_text_with_edits(&sheet));
    } else if let Some(url) = url {
        for_each_sheet(node(cx, document), FfiScopeSheets::ListAndAdopted, &mut |sheet| {
            if source.is_none() {
                source = source_text_of_sheet_at(sheet, &url);
            }
        });
    }
    source.map_or(0, Utf16String::into_raw)
}

/// The text of the user agent style sheet that DevTools names by the raw string `url`. Returns a raw string which the
/// caller takes over, or 0 if there is no such sheet.
///
/// # Safety
///
/// `url` must be a raw string that the caller gives up.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_css_user_agent_style_sheet_source(url: usize) -> usize {
    // SAFETY: Guaranteed by the caller.
    let url = unsafe { Utf16String::from_raw_owned(url) };
    [
        ("CSS/Default.css", UserAgentStyleSheetKind::Default),
        ("CSS/QuirksMode.css", UserAgentStyleSheetKind::QuirksMode),
        ("MathML/Default.css", UserAgentStyleSheetKind::MathML),
        ("SVG/Default.css", UserAgentStyleSheetKind::SVG),
    ]
    .into_iter()
    .find(|(name, _)| url == Utf16String::from_utf8(name))
    .map_or(0, |(_, kind)| {
        preparsed_user_agent_style_sheet_source_text(kind).into_raw()
    })
}

/// What DevTools names a style sheet of a document by, as CSS::StyleSheetIdentifier keeps it.
#[repr(C)]
pub struct FfiStyleSheetIdentifier {
    pub owner_type: StyleSheetOwnerType,
    pub has_dom_element_unique_id: bool,
    pub has_url: bool,
    pub dom_element_unique_id: i64,
    /// The raw string, which the callee takes over where there is one.
    pub url: usize,
    pub rule_count: usize,
}

impl From<StyleSheetIdentifier> for FfiStyleSheetIdentifier {
    fn from(identifier: StyleSheetIdentifier) -> Self {
        Self {
            owner_type: identifier.owner_type,
            has_dom_element_unique_id: identifier.dom_element_unique_id.is_some(),
            has_url: identifier.url.is_some(),
            dom_element_unique_id: identifier.dom_element_unique_id.unwrap_or_default(),
            url: identifier.url.map_or(0, Utf16String::into_raw),
            rule_count: identifier.rule_count,
        }
    }
}

fn gather_style_sheets(
    main_thread: &mut MainThread<'_>,
    sheet: &NativeStyleSheet,
    results: &mut Vec<StyleSheetIdentifier>,
) {
    results.extend(style_sheet_identifier(main_thread, sheet));

    for (index, identity) in sheet.import_rules() {
        if let Some(imported) = sheet.imported_sheet(identity) {
            gather_style_sheets(main_thread, &imported, results);
        } else {
            // We can gather this anyway, and hope it loads later
            results.push(StyleSheetIdentifier {
                owner_type: StyleSheetOwnerType::ImportRule,
                dom_element_unique_id: None,
                url: Some(sheet.rules().rule_at(index).import_href()),
                rule_count: 0,
            });
        }
    }
}

/// Calls `callback` with what names each of the CSS style sheets of `document` and the sheets they import.
///
/// # Safety
///
/// The document must be live, the call made on the main thread, and `callback` must take `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_document_visit_style_sheet_identifiers(
    document: EntryNode<'_>,
    context: *mut c_void,
    callback: unsafe extern "C" fn(*mut c_void, &FfiStyleSheetIdentifier),
) {
    let (mut main_thread, document) = document.enter();
    let mut identifiers = Vec::new();
    for_each_sheet(document, FfiScopeSheets::List, &mut |sheet| {
        gather_style_sheets(&mut main_thread, sheet, &mut identifiers);
    });
    for identifier in identifiers {
        // SAFETY: The callback takes the context, and the string of the identifier.
        unsafe { callback(context, &identifier.into()) };
    }
}

pub struct AppliedDeclaration {
    pub name: Utf16String,
    pub value: Utf16String,
    pub important: bool,
    pub is_custom_property: bool,
    pub inherits: bool,
    pub is_name_valid: bool,
    pub is_valid: bool,
}

/// One of the selectors of a rule, with each `&` replaced by what it names.
pub struct AppliedSelector {
    pub text: Utf16String,
    pub specificity: u32,
    pub matches: bool,
}

pub enum AppliedRuleOrigin {
    /// The style attribute of the element whose unique ID is `node_id`.
    StyleAttribute { node_id: i64, css_text: Utf16String },
    StyleRule {
        sheet: Rc<NativeStyleSheet>,
        /// The index of each rule on the way from the sheet to the rule in the list it is in.
        path: Vec<usize>,
        rule_type: NativeRuleType,
        selectors: Vec<AppliedSelector>,
        sheet_identifier: Option<StyleSheetIdentifier>,
        /// Whether the rule is one of the user agent's rather than of the page or the user.
        is_user_agent_rule: bool,
        /// What to name the rule by to edit it, or none for a rule that can't be edited.
        identity: Option<RuleIdentity>,
        /// The line and column of the rule in the text of its sheet, both counted from 0.
        source_position: Option<(u32, u32)>,
    },
}

/// What names a rule of a style sheet for as long as it is in the sheet. No other rule of the process ever has it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RuleIdentity {
    pub sheet: u64,
    pub rule: u64,
}

/// Declarations that apply to an element.
pub struct AppliedRule {
    pub origin: AppliedRuleOrigin,
    pub authored_text: Utf16String,
    pub declarations: Vec<AppliedDeclaration>,
    /// The unique ID of the element the inspected one inherits them from.
    pub inherited_node_id: Option<i64>,
}

fn serialized_value(value: &StyleValueData) -> Utf16String {
    let mut sink = TextSink::new();
    serialize_style_value(&mut sink, value, SerializationMode::Normal);
    sink.into_utf16_string()
}

/// The offset after the code point at `offset` of a style sheet's text, where a line break is one, and whether it is one.
fn next_source_offset(source: &[u16], offset: usize) -> (usize, bool) {
    let code_point = ak::unicode_utils::code_point_at(source, offset);
    let next = offset + if code_point > 0xffff { 2 } else { 1 };
    match u8::try_from(code_point) {
        Ok(b'\r') if source.get(next) == Some(&u16::from(b'\n')) => (next + 1, true),
        Ok(b'\r' | b'\n' | b'\x0c') => (next, true),
        _ => (next, false),
    }
}

fn source_offset_for_line_and_column(source: &[u16], position: (u32, u32)) -> Option<usize> {
    let (mut line, mut column) = (0, 0);
    let mut offset = 0;
    while offset < source.len() {
        if (line, column) == position {
            return Some(offset);
        }
        let (next, is_line_break) = next_source_offset(source, offset);
        (line, column) = if is_line_break {
            (line + 1, 0)
        } else {
            (line, column + 1)
        };
        offset = next;
    }
    ((line, column) == position).then_some(source.len())
}

fn line_and_column_at_end(source: &[u16]) -> (u32, u32) {
    let (mut line, mut column) = (0, 0);
    let mut offset = 0;
    while offset < source.len() {
        let (next, is_line_break) = next_source_offset(source, offset);
        (line, column) = if is_line_break {
            (line + 1, 0)
        } else {
            (line, column + 1)
        };
        offset = next;
    }
    (line, column)
}

/// The ASCII code units of `source` from `start` on with their offsets, 0 for any other unit, without those inside
/// comments, strings and escapes, which mean nothing to the structure of a rule. A string is its opening quote.
fn structural_units(source: &[u16], start: usize) -> impl Iterator<Item = (usize, u8)> {
    let unit_at = |offset: usize| source.get(offset).map_or(0, |&unit| u8::try_from(unit).unwrap_or(0));
    let mut offset = start;
    core::iter::from_fn(move || {
        while unit_at(offset) == b'/' && unit_at(offset + 1) == b'*' {
            offset += 2;
            while offset < source.len() && !(unit_at(offset) == b'*' && unit_at(offset + 1) == b'/') {
                offset += 1;
            }
            offset += 2;
        }
        if offset >= source.len() {
            return None;
        }
        let unit_offset = offset;
        let unit = unit_at(offset);
        offset += 1;
        if unit == b'\\' {
            offset += 1;
        } else if unit == b'"' || unit == b'\'' {
            while offset < source.len() && unit_at(offset) != unit {
                offset += if unit_at(offset) == b'\\' { 2 } else { 1 };
            }
            offset += 1;
        }
        Some((unit_offset, unit))
    })
}

/// Where the text between the braces of the first block at or after `start` is.
fn declaration_block_range(source: &[u16], start: usize) -> Option<Range<usize>> {
    let mut block_start = None;
    let mut block_depth = 0_usize;
    for (offset, unit) in structural_units(source, start) {
        if unit == b'{' {
            block_start.get_or_insert(offset + 1);
            block_depth += 1;
        } else if unit == b'}'
            && let Some(block_start) = block_start
        {
            block_depth -= 1;
            if block_depth == 0 {
                return Some(block_start..offset);
            }
        }
    }
    None
}

/// The part of `block`, the text of the block of a style rule, before its first nested rule.
// NB: The declarations after a nested rule are a rule of their own, of the type CSSNestedDeclarations.
fn text_before_nested_rules(block: &[u16]) -> &[u16] {
    /// A declaration or a nested rule, as far as it was read.
    #[derive(Default)]
    struct Item {
        start: Option<usize>,
        depth: usize,
    }
    let mut item = Item::default();
    for (offset, unit) in structural_units(block, 0) {
        if item.start.is_none() && matches!(unit, b' ' | b'\t' | b'\n' | b'\r' | b'\x0c') {
            continue;
        }
        let start = *item.start.get_or_insert(offset);
        match unit {
            b';' if item.depth == 0 => item = Item::default(),
            // NB: What starts with "--" is a custom property, whose value can have blocks.
            b'{' if item.depth == 0 && !block[start..].starts_with(&[u16::from(b'-'); 2]) => return &block[..start],
            b'{' | b'(' | b'[' => item.depth += 1,
            b'}' | b')' | b']' => item.depth = item.depth.saturating_sub(1),
            _ => {}
        }
    }
    block
}

/// The text of the declarations of `rule` as its author wrote them, if it is a style rule parsed from the text of a
/// sheet.
fn authored_text_of_rule(rules: &NativeRuleList, rule: &NativeRule) -> Option<Utf16String> {
    if rule.cssom_type() != NativeRuleType::Style {
        return None;
    }
    let source = rules.source_text()?;
    let source = source.to_utf16();
    let start = source_offset_for_line_and_column(&source, rules.position_in_source_text(rule)?)?;
    let block = declaration_block_range(&source, start)?;
    Some(Utf16String::from_utf16(text_before_nested_rules(&source[block])))
}

/// The style sheet of a document or shadow root, among those an element of `scope` can take rules from, that shares the
/// compiled program whose contents have the native identity `contents`.
fn sheet_that_shares_program(scope: NodeRef, contents: u64) -> Option<Rc<NativeStyleSheet>> {
    let document = scope.document();
    let scopes_around = core::iter::successors(Some(scope), |scope| scope.host().map(style_scope_of));
    let mut found = None;
    for scope in scopes_around.chain([document]).chain(shadow_roots(document)) {
        for_each_sheet(scope, FfiScopeSheets::List, &mut |sheet| {
            if found.is_none()
                && sheet
                    .shared_compiled()
                    .is_some_and(|shared| shared.contents().identity() == contents)
            {
                found = Some(sheet.retained());
            }
        });
        if found.is_some() {
            break;
        }
    }
    found
}

/// Collects the rules that apply to one element after another.
/// A shorthand gives an element's descendants something if any of its longhands does.
fn declaration_inherits(property_id: u16) -> bool {
    if property_is_shorthand(property_id) {
        return expanded_longhands_for_shorthand(property_id)
            .iter()
            .any(|&longhand| property_is_inherited(longhand));
    }
    property_is_inherited(property_id)
}

struct RuleCollector {
    document: NodeRef,
    host: &'static DocumentHost,
    include_user_agent_styles: bool,
    rules: Vec<AppliedRule>,
}

impl RuleCollector {
    fn custom_property_inherits(&self, name: &[u16]) -> bool {
        let name = Utf16FlyString::from_utf16(name);
        let read = self.host.begun_read_of_script_call(forced_read());
        with_engine(read, self.host, |engine| {
            engine.custom_property_registry().name_inherits(&name)
        })
    }

    fn has_inherited_declaration(&self, declarations: &DeclarationBlockHeader) -> bool {
        declarations
            .properties()
            .entries()
            .iter()
            .any(|entry| property_is_inherited(entry.property()))
            || declarations
                .custom_properties()
                .iter()
                .any(|property| self.custom_property_inherits(property.name.units()))
    }

    fn declarations_of_block(&self, declarations: &DeclarationBlockHeader) -> Vec<AppliedDeclaration> {
        let properties = declarations.properties().iter().map(|declaration| AppliedDeclaration {
            name: Utf16String::from_utf8(property_name(declaration.property_id)),
            value: serialized_value(declaration.value),
            important: declaration.important,
            is_custom_property: false,
            inherits: declaration_inherits(declaration.property_id),
            is_name_valid: true,
            is_valid: true,
        });
        let custom_properties = declarations
            .custom_properties()
            .iter()
            .map(|property| AppliedDeclaration {
                name: Utf16String::from_utf16(property.name.units()),
                value: serialized_value(property.declaration.value),
                important: property.declaration.important,
                is_custom_property: true,
                inherits: self.custom_property_inherits(property.name.units()),
                is_name_valid: true,
                is_valid: true,
            });
        properties.chain(custom_properties).collect()
    }

    fn declarations_of_authored_text(&self, text: &Utf16String, nested: Nested) -> Vec<AppliedDeclaration> {
        let random_function_index = RandomFunctionIndex::new(0);
        let context = ParseContext {
            in_quirks_mode: self.document.document_core().in_quirks_mode(),
            random_function_index: Some(&random_function_index),
            ..ParseContext::default()
        };
        parse_shared_block(
            TokenizerInput::Utf16(&text.to_utf16()),
            vec![RuleContext::Style],
            nested,
            Some(&context),
            true,
        )
        .authored_declarations
        .iter()
        .map(|declaration| AppliedDeclaration {
            name: Utf16String::from_utf16(&declaration.name),
            value: Utf16String::from_utf16(&declaration.value),
            important: declaration.important,
            is_custom_property: declaration.is_custom_property,
            inherits: if declaration.is_custom_property {
                self.custom_property_inherits(&declaration.name)
            } else {
                property_id_from_name(&declaration.name)
                    .is_some_and(|property| property != property_id::CUSTOM && declaration_inherits(property))
            },
            is_name_valid: declaration.is_name_valid,
            is_valid: declaration.is_valid,
        })
        .collect()
    }

    /// Whether `text` parses as what `block` declares now, which script can have changed since `text` was written.
    fn is_text_of_block(&self, text: &Utf16String, block: &DeclarationBlock) -> bool {
        let parsed = DeclarationBlock::new(SharedDeclarationBlock::default());
        parsed.cssom_set_text(
            text,
            CssomDeclarationContext::Style,
            self.document.document_core().in_quirks_mode(),
        );
        parsed.cssom_serialized() == block.cssom_serialized()
    }

    /// The text of the declarations of `rule`, a rule of `sheet` with the declarations `block`, as someone wrote them
    /// last: in DevTools, or else in the text of the sheet.
    fn written_text_of_rule(
        &self,
        sheet: &NativeStyleSheet,
        rule: &NativeRule,
        block: &DeclarationBlock,
    ) -> Option<Utf16String> {
        sheet
            .edited_text_of_rule(rule.cssom_identity())
            .map(|text| Utf16String::from_utf16(text_before_nested_rules(&text.to_utf16())))
            .into_iter()
            .chain(authored_text_of_rule(sheet.rules(), rule))
            .find(|text| self.is_text_of_block(text, block))
    }

    /// The text and the declarations that DevTools shows for `block`, whose author wrote it as `authored_text`.
    fn text_and_declarations(
        &self,
        authored_text: Option<Utf16String>,
        block: &DeclarationBlock,
        nested: Nested,
    ) -> (Utf16String, Vec<AppliedDeclaration>) {
        match authored_text {
            Some(text) => {
                let declarations = self.declarations_of_authored_text(&text, nested);
                (text, declarations)
            }
            None => (block.cssom_serialized(), self.declarations_of_block(&block.data())),
        }
    }

    fn append_style_attribute(
        &mut self,
        main_thread: &mut MainThread<'_>,
        element: NodeRef,
        block: &DeclarationBlock,
        inherited_node_id: Option<i64>,
    ) {
        synchronize_attribute(main_thread, element, || true);
        let authored_text = attribute(as_element(main_thread, element), ak::fly_string_raw!("style"))
            .map(|value| value.to_utf16_string());
        let (authored_text, declarations) = self.text_and_declarations(authored_text, block, Nested::No);
        self.rules.push(AppliedRule {
            origin: AppliedRuleOrigin::StyleAttribute {
                node_id: unique_id(main_thread, element),
                css_text: block.cssom_serialized(),
            },
            authored_text,
            declarations,
            inherited_node_id,
        });
    }

    /// The sheet that a rule of the engine that applies to `element` comes from, and the index of each rule on the way
    /// to it.
    fn sheet_and_path_of(&self, element: NodeRef, source: &RuleSource) -> Option<(Rc<NativeStyleSheet>, Vec<usize>)> {
        // NB: The contents of a shared compiled sheet are no sheet of the document, so only one of these names the
        //     source.
        let (sheet, rules) = match super::shared_sheets::shared_compiled_rules(self.host, source.sheet_identity) {
            Some(rules) => {
                // NB: The rules of a sheet are where the rules of the contents it shares are. The sheets in the shadow
                //     tree of a host come first, as one of them, rather than an equal one, has the :host rules.
                let sheet = element
                    .shadow_root()
                    .and_then(|shadow_root| sheet_that_shares_program(shadow_root, source.sheet_identity))
                    .or_else(|| sheet_that_shares_program(style_scope_of(element), source.sheet_identity))
                    .unwrap_or_else(|| NativeStyleSheet::new(rules.clone(), MediaList::default()));
                (sheet, rules)
            }
            None => {
                let sheet = sheet_source(self.host, source.sheet_identity)?;
                let rules = sheet.shared_rules().clone();
                (sheet, rules)
            }
        };
        let mut path = Vec::new();
        rules.find_path(source.identity, &mut path).then_some((sheet, path))
    }

    /// Appends the rule of the engine that `source` tells of, which decides for `element`. Which of the selectors of
    /// the rule matched is asked with a selector query, because the engine reports the rule rather than the selector,
    /// and a panel can afford to match each selector again.
    fn append_style_rule(
        &mut self,
        main_thread: &mut MayRunScript<'_>,
        element: NodeRef,
        source: &RuleSource,
        inherited_node_id: Option<i64>,
    ) {
        if source.origin == CascadeOrigin::UserAgent && !self.include_user_agent_styles {
            return;
        }
        if inherited_node_id.is_some() && !self.has_inherited_declaration(&source.declarations) {
            return;
        }
        let Some((sheet, path)) = self.sheet_and_path_of(element, source) else {
            return;
        };
        let rule = sheet.rules().rule_at_path(&path);

        let selectors = rule.absolutized_selectors();
        let mut selectors: Vec<AppliedSelector> = selectors
            .owned()
            .map(|selector| AppliedSelector {
                text: serialize_selector_ref(&selector),
                specificity: selector.view().specificity().packed(),
                matches: matches_selector(main_thread, element, selector),
            })
            .collect();
        // NB: A selector query knows no scope, namespaces, shadow host or pseudo-element, but the engine matched one of
        //     the selectors.
        if !selectors.iter().any(|selector| selector.matches) {
            for selector in &mut selectors {
                selector.matches = true;
            }
        }
        let block = rule
            .declaration_block()
            .expect("the rules that match an element declare something for it");
        let (authored_text, declarations) =
            self.text_and_declarations(self.written_text_of_rule(&sheet, &rule, block), block, Nested::Yes);
        self.rules.push(AppliedRule {
            origin: AppliedRuleOrigin::StyleRule {
                sheet_identifier: style_sheet_identifier(main_thread, &sheet),
                is_user_agent_rule: source.origin == CascadeOrigin::UserAgent,
                identity: (source.origin == CascadeOrigin::Author && sheet.is_held()).then(|| RuleIdentity {
                    sheet: sheet.identity(),
                    rule: rule.cssom_identity(),
                }),
                source_position: position_in_source_text_with_edits(&sheet, &rule),
                sheet,
                path,
                rule_type: rule.cssom_type(),
                selectors,
            },
            authored_text,
            declarations,
            inherited_node_id,
        });
    }

    fn append_rules_for_element(
        &mut self,
        main_thread: &mut MayRunScript<'_>,
        element: NodeRef,
        pseudo_element: Option<u8>,
        inline_declarations: Option<&DeclarationBlock>,
        inherited_node_id: Option<i64>,
    ) {
        if let Some(block) = inline_declarations
            && (inherited_node_id.is_none() || self.has_inherited_declaration(&block.data()))
        {
            self.append_style_attribute(main_thread, element, block, inherited_node_id);
        }

        let Some(node) = element.style_node_id() else {
            return;
        };
        let read = self.host.begun_read_of_script_call(forced_read());
        // The engine reports the rules in the order the cascade applies them, and the panel lists the winning one
        // first.
        let sources: Vec<RuleSource> = with_engine(read, self.host, |engine| {
            engine
                .matched_rules(&[node], true)
                .into_iter()
                .flatten()
                .flatten()
                .rev()
                .filter(|matched| matched.pseudo_element == pseudo_element)
                .filter_map(|matched| engine.rule_source(matched.rule))
                .collect()
        });
        for source in sources {
            self.append_style_rule(main_thread, element, &source, inherited_node_id);
        }
    }
}

/// The author style sheet named `identity` among `sheet` and the sheets it imports.
fn sheet_with_identity(sheet: &NativeStyleSheet, identity: u64) -> Option<Rc<NativeStyleSheet>> {
    if sheet.identity() == identity {
        return Some(sheet.retained());
    }
    let mut found = None;
    sheet.for_each_loaded_import(|imported| {
        if found.is_none() {
            found = sheet_with_identity(imported, identity);
        }
    });
    found
}

/// Has `read` read the rule that `identity` names of the author style sheets of the document of `node`, as its sheet and
/// the index of each rule on the way to it, if the rule is still there.
pub fn with_rule_of_identity<R>(
    _: impl OnMainThread,
    node: NodeRef,
    identity: RuleIdentity,
    read: impl FnOnce(&NativeStyleSheet, &[usize]) -> R,
) -> Option<R> {
    let document = node.document();
    let mut found = None;
    for scope in core::iter::once(document).chain(shadow_roots(document)) {
        // NB: The active sheets include those that are injected into the scope, but not those that are disabled.
        for sheets in [FfiScopeSheets::ListAndAdopted, FfiScopeSheets::Active] {
            for_each_sheet(scope, sheets, &mut |sheet| {
                if found.is_none() {
                    found = sheet_with_identity(sheet, identity.sheet);
                }
            });
        }
    }
    let sheet = found?;
    let mut path = Vec::new();
    sheet
        .rules()
        .find_path(identity.rule, &mut path)
        .then(|| read(&sheet, &path))
}

/// The selector that DevTools gives a new rule for `element`, which its ID, its classes or else its name make.
pub fn selector_for_new_rule(cx: impl OnMainThread, element: NodeRef) -> Option<Utf16String> {
    let main_thread = MainThread::of(cx);
    element.element_core()?;
    let element = as_element(&main_thread, element);
    let mut selector = Utf16StringBuilder::new();
    if let Some(id) = attribute(element, ak::fly_string_raw!("id")).filter(|id| !id.units().is_empty()) {
        selector.append_ascii("#");
        selector.append(serialize_an_identifier(&id.to_utf16_string()).as_units());
        return Some(selector.into_utf16_string());
    }
    for class in element.classes() {
        selector.append_ascii(".");
        selector.append(serialize_an_identifier(&Utf16String::from(Utf16View::from(class.units()))).as_units());
    }
    if element.classes().is_empty() {
        selector.append(
            serialize_an_identifier(&Utf16String::from(Utf16View::from(element.local_name().units()))).as_units(),
        );
    }
    Some(selector.into_utf16_string())
}

/// Which rules beside those of the element DevTools asks for.
#[derive(Clone, Copy)]
pub struct AppliedRulesOptions {
    pub include_inherited: bool,
    pub include_user_agent_styles: bool,
}

/// The rules that apply to `element`, or to its pseudo-element `pseudo_element`, if that is set, whose style
/// attribute declares `inline_declarations`, and then those of each element it inherits from.
pub fn applied_rules(
    cx: impl OnMainThread,
    element: &NodeCell,
    pseudo_element: Option<u8>,
    options: AppliedRulesOptions,
) -> Vec<AppliedRule> {
    let (mut main_thread, element) = crate::dom::bindings::may_run_script_and_node(cx, element);
    // Asking for the rules that match is an observation boundary. A read of the style of a detached document can arrive
    // while mutation facts are still staged, which the committed arrangement does not know.
    let (_, read) = begin_layout_read(element.document());
    if has_pending_transaction(element.document(), read) {
        flush(&mut main_thread, element.document());
    }
    let styled_element = match pseudo_element {
        Some(pseudo_element) => referenced_element(element, pseudo_element),
        None => Some(element),
    };
    let inline_declarations = styled_element
        .and_then(|element| inline_style_declarations(&main_thread, element))
        .map(DeclarationBlock::new);
    let document = element.document();
    let mut collector = RuleCollector {
        document,
        host: host_of(document),
        include_user_agent_styles: options.include_user_agent_styles,
        rules: Vec::new(),
    };
    collector.append_rules_for_element(
        &mut main_thread,
        element,
        pseudo_element,
        inline_declarations.as_ref(),
        None,
    );
    if !options.include_inherited {
        return collector.rules;
    }

    let parent_of = |main_thread: &MainThread<'_>, element: NodeRef| {
        as_element(main_thread, element)
            .element_to_inherit_style_from()
            .map(|parent| NodeRef::from(parent.node()))
    };
    let mut ancestor = if pseudo_element.is_some() {
        Some(element)
    } else {
        parent_of(&main_thread, element)
    };
    while let Some(element) = ancestor {
        let declarations = inline_style_declarations(&main_thread, element).map(DeclarationBlock::new);
        let node_id = unique_id(&mut main_thread, element);
        collector.append_rules_for_element(&mut main_thread, element, None, declarations.as_ref(), Some(node_id));
        ancestor = parent_of(&main_thread, element);
    }
    collector.rules
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utf16(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    #[test]
    fn positions_count_code_points_and_every_kind_of_newline() {
        let source = utf16("a\r\nb\rc\n\u{1f600}d\x0ce");
        let offset = |line, column| source_offset_for_line_and_column(&source, (line, column));
        assert_eq!(offset(0, 0), Some(0));
        assert_eq!(offset(1, 0), Some(3));
        assert_eq!(offset(2, 0), Some(5));
        assert_eq!(offset(3, 1), Some(9));
        assert_eq!(offset(4, 1), Some(source.len()));
        assert_eq!(offset(5, 0), None);
    }

    #[test]
    fn a_declaration_block_ends_at_its_own_brace() {
        let block = |text: &str| {
            let text = utf16(text);
            declaration_block_range(&text, 0).map(|range| String::from_utf16_lossy(&text[range]))
        };
        assert_eq!(block("a { b { c: d } } e { }").as_deref(), Some(" b { c: d } "));
        assert_eq!(
            block("[a='{'] /* { */ { content: '}\\'}'; /* } */ }").as_deref(),
            Some(" content: '}\\'}'; /* } */ ")
        );
        assert_eq!(block("} a { b: c"), None);
        assert_eq!(block("a\\{ { b: \\} }").as_deref(), Some(" b: \\} "));
    }

    #[test]
    fn edits_replace_selectors_and_declarations() {
        let source = utf16("a { b: c; & d { e: f } }\ng  { h: i }");
        let edit = |column, line, selector: Option<&str>, text: Option<&str>| EditedRule {
            position: Some((line, column)),
            selector: selector.map(Utf16String::from_utf8),
            text: text.map(Utf16String::from_utf8),
        };
        let mut rules = vec![edit(0, 1, Some("j"), Some("k: l")), edit(0, 0, None, Some("m: n"))];
        rules.push(EditedRule::default());
        let edits: Vec<_> = edits_of_source(&source, &rules)
            .into_iter()
            .map(|(range, text)| {
                (
                    String::from_utf16_lossy(&source[range]),
                    String::from_utf16_lossy(&text),
                )
            })
            .collect();
        let expected = [(" b: c; ", "m: n;"), ("g", "j"), (" h: i ", "k: l")];
        assert_eq!(
            edits,
            expected.map(|(before, after)| (before.to_owned(), after.to_owned()))
        );
        assert_eq!(line_and_column_at_end(&source), (1, 11));
    }

    #[test]
    fn the_declarations_of_a_rule_end_at_its_first_nested_rule() {
        let text = |block: &str| String::from_utf16_lossy(text_before_nested_rules(&utf16(block)));
        assert_eq!(text(" a: b; c: d "), " a: b; c: d ");
        assert_eq!(text(" a: b; /* c: d; */ & e { f: g } h: i"), " a: b; /* c: d; */ ");
        assert_eq!(text("a: b; @media (c: d) { e: f }"), "a: b; ");
        assert_eq!(text("--a: { b: c }; d: e; &:is(f, g) {}"), "--a: { b: c }; d: e; ");
        assert_eq!(text("a: b(c;d); e: \"}{\"; f {"), "a: b(c;d); e: \"}{\"; ");
    }
}
