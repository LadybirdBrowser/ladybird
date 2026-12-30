/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Parsing the text of rules for the document that a style sheet is in.

use crate::css::css_tokenizer::TokenizerInput;
use crate::css::ffi_support::FfiUtf16View;
use crate::css::media_features::FfiViewportSize;
use crate::css::media_list::MediaList;
use crate::css::parser::syntax_parser::{ParsedStyleSheet, only_rule, parse_shared_rule, parse_shared_stylesheet};
use crate::css::parser::value_parser::{ParseContext, RandomFunctionIndex};
use crate::css::rule::{NativeRule, NativeRuleList, RuleInsertionResult};
use crate::css::style::sheet_input::rule_inserted;
use crate::css::style_sheet::NativeStyleSheet;
use crate::dom::bindings::{OnMainThread, OnMainThreadByContract, node};
use crate::dom::cssom_view::viewport_rect;
use crate::dom::node::NodeCell;
use crate::dom::node_ref::NodeRef;
use crate::encoding_detection::css_decode_bytes;
use libwebcommon_rust::mime_sniff::mime_type::MimeType;
use std::rc::Rc;
use std::sync::Arc;

/// What a document gives the parse of its style sheets, for any thread.
#[derive(Default)]
struct DocumentContext {
    in_quirks_mode: bool,
    url: String,
    viewport_size: Option<FfiViewportSize>,
}

impl DocumentContext {
    fn of(document: NodeRef) -> Self {
        let viewport = viewport_rect(document);
        Self {
            in_quirks_mode: document.document_core().in_quirks_mode(),
            url: document.document_core().url.get().as_str().to_owned(),
            viewport_size: Some(FfiViewportSize {
                width: viewport.width.to_double(),
                height: viewport.height.to_double(),
            }),
        }
    }

    fn parse<R>(&self, parse: impl FnOnce(ParseContext<'_>) -> R) -> R {
        parse(ParseContext {
            in_quirks_mode: self.in_quirks_mode,
            document_url: ak::Span::new(self.url.as_bytes()),
            viewport_size: self.viewport_size.as_ref(),
            random_function_index: Some(&RandomFunctionIndex::default()),
            ..ParseContext::default()
        })
    }
}

/// The bytes of a style sheet that was fetched for a document, which any thread may decode and parse.
pub struct FetchedStyleSheet {
    document: DocumentContext,
    environment_encoding: Option<&'static str>,
    mime_type_charset: Option<String>,
    bytes: Vec<u8>,
}

impl FetchedStyleSheet {
    pub fn new(
        cx: impl OnMainThread,
        document: &NodeCell,
        environment_encoding: Option<&'static str>,
        mime_type: Option<&MimeType>,
        bytes: &[u8],
    ) -> Self {
        let mut parameters = mime_type.into_iter().flat_map(MimeType::parameters);
        Self {
            document: DocumentContext::of(node(cx, document)),
            environment_encoding,
            mime_type_charset: parameters
                .find(|(name, _)| *name == "charset")
                .map(|(_, charset)| charset.to_owned()),
            bytes: bytes.to_vec(),
        }
    }

    pub fn parse(self) -> Arc<ParsedStyleSheet> {
        let charset = self.mime_type_charset.as_ref().map(String::as_bytes);
        let text = css_decode_bytes(self.environment_encoding, charset, &self.bytes);
        self.document
            .parse(|context| parse_shared_stylesheet(text.as_units().into(), Some(&context)))
    }
}

impl NativeStyleSheet {
    /// The document whose sheet this is, or that it was parsed for while it is in none.
    fn document_for_parsing(&self) -> Option<NodeRef> {
        self.owning_document().or_else(|| self.engine.parsing_document())
    }

    pub fn is_parsed_in_quirks_mode(&self, _: impl OnMainThread) -> bool {
        self.document_for_parsing()
            .is_some_and(|document| document.document_core().in_quirks_mode())
    }

    fn with_parse_context<R>(&self, parse: impl FnOnce(&ParseContext<'_>) -> R) -> R {
        let namespaces = self.rules().namespace_context();
        let document = self.document_for_parsing().map(DocumentContext::of).unwrap_or_default();
        document.parse(|context| {
            parse(&ParseContext {
                declared_namespaces: namespaces.as_deref(),
                ..context
            })
        })
    }

    /// https://drafts.csswg.org/cssom/#parse-a-css-rule
    pub fn parse_rule(&self, _: impl OnMainThread, text: TokenizerInput<'_>) -> Option<Rc<NativeRule>> {
        let parse = self.with_parse_context(|context| parse_shared_rule(text, Vec::new(), false, Some(context)));
        parse.report_errors();
        only_rule(parse)
    }

    /// The rules that the text of a whole style sheet parses to.
    pub fn parse_rules(&self, _: impl OnMainThread, text: TokenizerInput<'_>) -> Rc<NativeRuleList> {
        let parse = self.with_parse_context(|context| parse_shared_stylesheet(text, Some(context)));
        parse.report_errors();
        NativeRuleList::from_parsed(parse)
    }
}

/// The rules of `text`, the text of a style sheet for `document`, or for no document.
pub(crate) fn parse_the_rules_of_a_style_sheet(
    document: Option<NodeRef>,
    text: TokenizerInput<'_>,
    is_content_blocker: bool,
) -> Rc<NativeRuleList> {
    if text.is_empty() {
        return NativeRuleList::new(Vec::new(), None);
    }
    let parse = document.map(DocumentContext::of).unwrap_or_default().parse(|context| {
        parse_shared_stylesheet(
            text,
            Some(&ParseContext {
                is_content_blocker,
                ..context
            }),
        )
    });
    parse.report_errors();
    NativeRuleList::from_parsed(parse)
}

/// The native sheet of `text`, the text of a style sheet for `document`, or for no document.
///
/// # Safety
///
/// This runs on the document thread, on which no code holds a borrow of a node.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_css_parse_style_sheet(
    document: Option<&NodeCell>,
    text: FfiUtf16View,
    is_content_blocker: bool,
) -> *const NativeStyleSheet {
    // SAFETY: Guaranteed by the caller.
    let document = document.map(|document| node(unsafe { OnMainThreadByContract::new() }, document));
    let text = text.units().unwrap_or(TokenizerInput::Latin1(&[]));
    Rc::into_raw(NativeStyleSheet::new(
        parse_the_rules_of_a_style_sheet(document, text, is_content_blocker),
        MediaList::default(),
    ))
}

/// Inserts the rule that `text` parses to, for a C++ test of what the edit does to a sheet that shares its rules.
/// Returns whether the rule was inserted.
///
/// # Safety
///
/// This runs on the document thread, on which no code holds a borrow of a node.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_sheet_insert_rule(sheet: &NativeStyleSheet, text: FfiUtf16View, index: usize) -> bool {
    // SAFETY: Guaranteed by the caller.
    let cx = unsafe { OnMainThreadByContract::new() };
    let Some(rule) = text.units().and_then(|text| sheet.parse_rule(cx, text)) else {
        return false;
    };
    if sheet.rules().cssom_insert_rule(index, rule.clone(), false) != RuleInsertionResult::Success {
        return false;
    }
    rule_inserted(cx, sheet, &rule);
    true
}
