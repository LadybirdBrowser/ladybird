/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Parsing the text of rules for the document that a style sheet is in.

use crate::css::css_tokenizer::TokenizerInput;
use crate::css::ffi_support::FfiUtf16View;
use crate::css::media_features::FfiViewportSize;
use crate::css::parser::syntax_parser::{only_rule, parse_shared_rule, parse_shared_stylesheet};
use crate::css::parser::value_parser::{ParseContext, RandomFunctionIndex};
use crate::css::rule::{NativeRule, NativeRuleList, RuleInsertionResult};
use crate::css::style::sheet_input::rule_inserted;
use crate::css::style_sheet::NativeStyleSheet;
use crate::dom::bindings::{OnMainThread, OnMainThreadByContract};
use crate::dom::cssom_view::viewport_rect;
use crate::dom::node_ref::NodeRef;
use std::rc::Rc;

/// Calls `parse` with the context that a sheet of `document`, or of no document, is parsed in.
fn with_parse_context<R>(document: Option<NodeRef>, parse: impl FnOnce(ParseContext<'_>) -> R) -> R {
    let random_function_index = RandomFunctionIndex::default();
    let context = ParseContext {
        random_function_index: Some(&random_function_index),
        ..ParseContext::default()
    };
    let Some(document) = document else {
        return parse(context);
    };
    let url = document.document_core().url.get();
    let viewport = viewport_rect(document);
    let viewport_size = FfiViewportSize {
        width: viewport.width.to_double(),
        height: viewport.height.to_double(),
    };
    parse(ParseContext {
        in_quirks_mode: document.document_core().in_quirks_mode(),
        document_url: ak::Span::new(url.as_str().as_bytes()),
        viewport_size: Some(&viewport_size),
        ..context
    })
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
        with_parse_context(self.document_for_parsing(), |context| {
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
