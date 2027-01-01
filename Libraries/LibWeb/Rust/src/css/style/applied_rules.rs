/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The rules that apply to an element, and the style sheets of a document, as DevTools shows them.

use crate::dom::entry_node::EntryNode;
use std::ffi::c_void;
use std::rc::Rc;

use ak::{Utf16FlyString, Utf16String};

use super::engine_calls::with_engine;
use super::pipeline::matched_rules::RuleSource;
use super::scope_sheets::{FfiScopeSheets, for_each_sheet};
use super::sheet_input::{host_of, sheet_source};
use super::style_update::has_pending_transaction;
use super::transaction::flush;
use crate::css::cascaded_properties::CascadeOrigin;
use crate::css::css_tokenizer::TokenizerInput;
use crate::css::declaration_block::{DeclarationBlock, DeclarationBlockHeader};
use crate::css::media_list::MediaList;
use crate::css::parser::syntax_parser::{
    Nested, RuleContext, parse_shared_block, preparsed_user_agent_style_sheet_source_text,
};
use crate::css::parser::value_parser::{ParseContext, RandomFunctionIndex};
use crate::css::property_metadata::{property_id, property_id_from_name, property_is_inherited, property_name};
use crate::css::rule::{NativeRule, NativeRuleList, NativeRuleType};
use crate::css::selector_serialization::serialize_selector_ref;
use crate::css::serialize::{SerializationMode, TextSink, serialize_style_value};
use crate::css::static_data::UserAgentStyleSheetKind;
use crate::css::style_sheet::NativeStyleSheet;
use crate::css::style_value::StyleValueData;
use crate::dom::attributes::synchronize_attribute;
use crate::dom::bindings::{OnMainThreadByContract, node};
use crate::dom::cssom_view::forced_read;
use crate::dom::document::begin_layout_read;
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
    } else {
        ak::dbgln!("Style sheet has no owner rule or owner node; skipping");
        return None;
    };

    Some(StyleSheetIdentifier {
        owner_type,
        dom_element_unique_id,
        url: sheet.source().href(),
        rule_count: sheet.rules().len(),
    })
}

/// The text of the first sheet that is at `url` among `sheet` and the sheets it imports, if that has one.
fn source_text_of_sheet_at(sheet: &NativeStyleSheet, url: &Utf16String) -> Option<Utf16String> {
    if sheet.source().href().as_ref() == Some(url) {
        return sheet.rules().source_text();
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
        source = associated_sheet(element).and_then(|sheet| sheet.rules().source_text());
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
    },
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

fn source_offset_for_line_and_column(source: &[u16], position: (u32, u32)) -> Option<usize> {
    let (mut line, mut column) = (0, 0);
    let mut offset = 0;
    while offset < source.len() {
        if (line, column) == position {
            return Some(offset);
        }
        let code_point = ak::unicode_utils::code_point_at(source, offset);
        offset += if code_point > 0xffff { 2 } else { 1 };
        match u8::try_from(code_point) {
            Ok(b'\r') => {
                if source.get(offset) == Some(&u16::from(b'\n')) {
                    offset += 1;
                }
                line += 1;
                column = 0;
            }
            Ok(b'\n' | b'\x0c') => {
                line += 1;
                column = 0;
            }
            _ => column += 1,
        }
    }
    ((line, column) == position).then_some(source.len())
}

/// The text between the braces of the first block at or after `start`.
fn declaration_block_text(source: &[u16], start: usize) -> Option<&[u16]> {
    let unit_at = |offset: usize| source.get(offset).map_or(0, |&unit| u8::try_from(unit).unwrap_or(0));
    let mut string_quote = None;
    let mut in_comment = false;
    let mut escaped = false;
    let mut block_start = None;
    let mut block_depth = 0_usize;

    let mut offset = start;
    while offset < source.len() {
        let unit = unit_at(offset);
        let next_unit = unit_at(offset + 1);
        if in_comment {
            if unit == b'*' && next_unit == b'/' {
                in_comment = false;
                offset += 1;
            }
        } else if string_quote.is_some() {
            if escaped {
                escaped = false;
            } else if unit == b'\\' {
                escaped = true;
            } else if string_quote == Some(unit) {
                string_quote = None;
            }
        } else if unit == b'/' && next_unit == b'*' {
            in_comment = true;
            offset += 1;
        } else if unit == b'"' || unit == b'\'' {
            string_quote = Some(unit);
        } else if unit == b'{' {
            block_start.get_or_insert(offset + 1);
            block_depth += 1;
        } else if unit == b'}'
            && let Some(block_start) = block_start
        {
            block_depth -= 1;
            if block_depth == 0 {
                return Some(&source[block_start..offset]);
            }
        }
        offset += 1;
    }
    None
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
    declaration_block_text(&source, start).map(Utf16String::from_utf16)
}

/// Collects the rules that apply to one element after another.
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
            inherits: property_is_inherited(declaration.property_id),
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
                    .is_some_and(|property| property != property_id::CUSTOM && property_is_inherited(property))
            },
            is_name_valid: declaration.is_name_valid,
            is_valid: declaration.is_valid,
        })
        .collect()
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

    /// The sheet that a rule of the engine comes from.
    fn sheet_of(&self, source: &RuleSource) -> Option<Rc<NativeStyleSheet>> {
        // NB: The contents of a shared compiled sheet are no sheet of the document, so only one of these names the
        //     source.
        match super::shared_sheets::shared_compiled_rules(self.host, source.sheet_identity) {
            Some(rules) => Some(NativeStyleSheet::new(rules, MediaList::new(Default::default()))),
            None => sheet_source(self.host, source.sheet_identity),
        }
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
        let Some(sheet) = self.sheet_of(source) else {
            return;
        };
        if source.origin == CascadeOrigin::UserAgent && !self.include_user_agent_styles {
            return;
        }
        if inherited_node_id.is_some() && !self.has_inherited_declaration(&source.declarations) {
            return;
        }
        let mut path = Vec::new();
        if !sheet.rules().find_path(source.identity, &mut path) {
            return;
        }
        let rule = sheet.rules().rule_at_path(&path);

        let selectors = rule.absolutized_selectors();
        // NB: A selector query knows no scope, namespaces or shadow host, but the engine matched one of the selectors.
        let is_lone_selector = selectors.owned().count() == 1;
        let selectors = selectors
            .owned()
            .map(|selector| AppliedSelector {
                text: serialize_selector_ref(&selector),
                specificity: selector.view().specificity().packed(),
                matches: is_lone_selector || matches_selector(main_thread, element, selector),
            })
            .collect();
        let block = rule
            .declaration_block()
            .expect("the rules that match an element declare something for it");
        let (authored_text, declarations) =
            self.text_and_declarations(authored_text_of_rule(sheet.rules(), &rule), block, Nested::Yes);
        self.rules.push(AppliedRule {
            origin: AppliedRuleOrigin::StyleRule {
                sheet_identifier: style_sheet_identifier(main_thread, &sheet),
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
                .filter(|matched| matched.pseudo_element.is_none())
                .filter_map(|matched| engine.rule_source(matched.rule))
                .collect()
        });
        for source in sources {
            self.append_style_rule(main_thread, element, &source, inherited_node_id);
        }
    }
}

/// Which rules beside those of the element DevTools asks for.
#[derive(Clone, Copy)]
pub struct AppliedRulesOptions {
    pub include_inherited: bool,
    pub include_user_agent_styles: bool,
}

/// The rules that apply to `element`, or to a pseudo-element of it where `is_pseudo_element` is set, whose style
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
    collector.append_rules_for_element(&mut main_thread, element, inline_declarations.as_ref(), None);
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
        collector.append_rules_for_element(&mut main_thread, element, declarations.as_ref(), Some(node_id));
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
        let block = |text: &str| declaration_block_text(&utf16(text), 0).map(String::from_utf16_lossy);
        assert_eq!(block("a { b { c: d } } e { }").as_deref(), Some(" b { c: d } "));
        assert_eq!(
            block("[a='{'] /* { */ { content: '}\\'}'; /* } */ }").as_deref(),
            Some(" content: '}\\'}'; /* } */ ")
        );
        assert_eq!(block("} a { b: c"), None);
    }
}
