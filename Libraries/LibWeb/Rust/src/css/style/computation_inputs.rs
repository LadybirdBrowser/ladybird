/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The document computation inputs the host lends the engine for a style update.

use super::bridge::{
    FfiCustomFunctionEntry, FfiDocumentStyleComputationInputs, FfiHostHandle, FfiStyleSheetResourceContextEntry,
};
use super::document_style::supported_color_scheme_codes;
use super::font_computer::font_computer_hooks;
use super::non_author_sheets::{NonAuthorOrigin, non_author_sheets};
use super::rule_cache::add_custom_functions_of_scope;
use super::scope_sheets::{
    FfiScopeSheets, for_each_sheet, parent_style_scope, publish_rule_caches_of_document, style_engine_tree_scope,
    with_rule_cache,
};
use super::sheet_input::{host_of, style_resource_base_url};
use super::style_computer::{media_features_for_style_update, preferred_color_scheme};
use crate::css::style_sheet::{NativeStyleSheet, NativeStyleSheetFlag};
use crate::dom::dispatch::document_with_api_base_url;
use crate::dom::document::device_pixels_per_css_pixel_for_style;
use crate::dom::document_shadow_roots::shadow_roots;
use crate::dom::entry_node::EntryNode;
use crate::dom::node_ref::NodeRef;
use crate::fast_hash::FastSet;
use crate::stage::MainThread;
use std::sync::Arc;

/// The resource contexts of the document's style sheets as the last transaction was lent them, and what they were
/// collected against. A document can have a shadow root, and a sheet, per element, so they are collected again only once
/// either has moved on.
pub(super) struct StyleSheetResourceContexts {
    /// What the entries borrow.
    base_urls: Vec<Box<str>>,
    entries: Vec<FfiStyleSheetResourceContextEntry>,
    style_sheet_set_generation: u64,
    document_api_base_url: Box<str>,
    version: u64,
}

impl StyleSheetResourceContexts {
    fn append(&mut self, source_identity: u64, base_url: Box<str>, origin_clean: bool) {
        self.entries.push(FfiStyleSheetResourceContextEntry {
            source_identity,
            base_url: base_url.as_ptr(),
            base_url_length: base_url.len(),
            has_base_url: !base_url.is_empty(),
            origin_clean,
        });
        self.base_urls.push(base_url);
    }

    fn collect_sheet(&mut self, document: NodeRef, sheet: &NativeStyleSheet, collected: &mut FastSet<u64>) {
        // A sheet's context is its own, whichever scope reaches it: a constructed sheet adopted by many shadow roots is
        // collected once.
        if !collected.insert(sheet.identity()) {
            return;
        }
        let base_url = if sheet.source().own_base_url().is_none() && sheet.owning_document() == Some(document) {
            self.document_api_base_url.clone()
        } else {
            style_resource_base_url(sheet, None).into()
        };
        self.append(
            sheet.identity(),
            base_url,
            sheet.flag(NativeStyleSheetFlag::OriginClean),
        );
        sheet.for_each_loaded_import(|imported| self.collect_sheet(document, imported, collected));
        // A sheet whose rules are compiled from a shared snapshot has those rules name the snapshot's native sheet,
        // which shares the sheet's base URL.
        if sheet.shares_compiled_style_sheet()
            && let Some(shared) = sheet.shared_compiled()
            && collected.insert(shared.contents().identity())
        {
            self.append(shared.contents().identity(), shared.base_url().into(), true);
        }
    }

    fn collect(document: NodeRef, document_api_base_url: Box<str>, version: u64) -> Self {
        let mut contexts = Self {
            base_urls: Vec::new(),
            entries: Vec::new(),
            style_sheet_set_generation: document.document_core().style_sheet_set_generation(),
            document_api_base_url,
            version,
        };
        let mut collected = FastSet::default();
        let mut collect = |sheet: &NativeStyleSheet| contexts.collect_sheet(document, sheet, &mut collected);
        non_author_sheets(document, NonAuthorOrigin::UserAgent, &mut collect);
        non_author_sheets(document, NonAuthorOrigin::User, &mut collect);
        for_each_sheet(document, FfiScopeSheets::Active, &mut collect);
        for shadow_root in shadow_roots(document) {
            for_each_sheet(shadow_root, FfiScopeSheets::Active, &mut collect);
        }
        contexts
    }
}

/// Whether a style scope of `document` holds a `@starting-style` rule, without which every element's starting style is
/// its after-change style.
// OPTIMIZATION: Only a change to the document's style sheets or shadow roots moves the answer.
fn has_starting_style_rules(document: NodeRef) -> bool {
    let memo = host_of(document).engine_memo();
    let generation = Some(document.document_core().style_sheet_set_generation());
    if memo.starting_style_rules_checked_generation.replace(generation) != generation {
        memo.document_has_starting_style_rules.set(false);
        memo.document_has_size_dependent_starting_style.set(false);
        for scope in std::iter::once(document).chain(shadow_roots(document)) {
            with_rule_cache(scope, |cache| {
                let Some(cache) = cache else {
                    return;
                };
                if cache.has_starting_style_rules() {
                    memo.document_has_starting_style_rules.set(true);
                }
                if cache.has_size_dependent_starting_style() {
                    memo.document_has_size_dependent_starting_style.set(true);
                }
            });
        }
    }
    memo.document_has_starting_style_rules.get()
}

#[unsafe(no_mangle)]
pub extern "C" fn style_engine_document_has_starting_style_rules(document: EntryNode<'_>) -> bool {
    let (_, document) = document.enter();
    has_starting_style_rules(document)
}

#[unsafe(no_mangle)]
pub extern "C" fn style_engine_document_has_size_dependent_starting_style(document: EntryNode<'_>) -> bool {
    let (_, document) = document.enter();
    has_starting_style_rules(document)
        && host_of(document)
            .engine_memo()
            .document_has_size_dependent_starting_style
            .get()
}

/// Whether a style scope of `document` holds an `@function` rule.
// OPTIMIZATION: Only a change to the document's style sheets or shadow roots moves the answer, so a style update visits
//               them only after one, and a document with many shadow trees pays nothing per update.
fn has_function_rules(document: NodeRef) -> bool {
    let memo = host_of(document).engine_memo();
    let generation = Some(document.document_core().style_sheet_set_generation());
    if memo.function_rules_checked_generation.replace(generation) != generation {
        let has_function_rules = std::iter::once(document)
            .chain(shadow_roots(document))
            .any(|scope| with_rule_cache(scope, |cache| cache.is_some_and(|cache| cache.has_functions())));
        memo.document_has_function_rules.set(has_function_rules);
    }
    memo.document_has_function_rules.get()
}

/// What a style update's document computation inputs lend the engine for the call that takes them, which copies what it
/// keeps.
pub(super) struct LentComputationInputs {
    pub(super) inputs: FfiDocumentStyleComputationInputs,
    /// What the inputs borrow.
    _custom_functions: Vec<FfiCustomFunctionEntry>,
}

/// Gathers the computation inputs of `document` for the call that takes them, which must come before anything changes
/// the document.
pub(super) fn gather_computation_inputs(main_thread: &mut MainThread<'_>, document: NodeRef) -> LentComputationInputs {
    let host = host_of(document);
    let memo = host.engine_memo();
    publish_rule_caches_of_document(document);

    let api_document = document_with_api_base_url(document);
    let document_api_base_url = api_document.document_object().borrow_base_url();
    let mut contexts = memo.style_sheet_resource_contexts.borrow_mut();
    let contexts = match &mut *contexts {
        Some(contexts)
            if contexts.style_sheet_set_generation == document.document_core().style_sheet_set_generation()
                && *contexts.document_api_base_url == *document_api_base_url.as_str() =>
        {
            contexts
        }
        contexts => {
            let version = contexts.as_ref().map_or(0, |contexts| contexts.version) + 1;
            contexts.insert(StyleSheetResourceContexts::collect(
                document,
                document_api_base_url.as_str().into(),
                version,
            ))
        }
    };

    let style = document.document_core().style().ensure();
    let viewport_size = memo.style_computer.viewport_size();
    let media_features = media_features_for_style_update(document);

    // Each scope's @function rules, published after the media environment is settled: a media change rebuilds the
    // definitions. The style engine decides which of them a call names. Most documents hold none, and then no scope is
    // published.
    let mut custom_functions = Vec::new();
    if has_function_rules(document) {
        for scope in std::iter::once(document).chain(shadow_roots(document)) {
            let parent = parent_style_scope(scope);
            with_rule_cache(scope, |cache| {
                add_custom_functions_of_scope(
                    &mut custom_functions,
                    host,
                    cache,
                    style_engine_tree_scope(scope),
                    parent.map(style_engine_tree_scope),
                );
            });
        }
    }

    let has_starting_style_rules = has_starting_style_rules(document);
    memo.last_style_update_has_starting_style_rules
        .set(has_starting_style_rules);

    let supported_schemes = supported_color_scheme_codes(document);
    let supported_schemes_of_list = supported_schemes.as_deref().unwrap_or_default();
    let mut document_supported_scheme_codes = [0; 4];
    document_supported_scheme_codes[..supported_schemes_of_list.len()].copy_from_slice(supported_schemes_of_list);
    let base_url = document.document_object().borrow_base_url();
    let base_url = base_url.as_str();

    let inputs = FfiDocumentStyleComputationInputs {
        content_blocker_sheet: host.non_author_sheets().content_blocker_sheet(),
        in_quirks_mode: document.document_core().in_quirks_mode(),
        viewport_width: viewport_size.width,
        viewport_height: viewport_size.height,
        device_pixels_per_css_pixel: device_pixels_per_css_pixel_for_style(document),
        font_environment_generation: (font_computer_hooks(main_thread).environment_generation)(document.cell()),
        preferred_color_scheme: preferred_color_scheme(document),
        has_document_supported_schemes: supported_schemes.is_some(),
        document_supported_scheme_count: supported_schemes_of_list.len() as u8,
        document_supported_scheme_codes,
        document_base_url: FfiHostHandle::from_pointer(base_url.as_ptr().cast()),
        document_base_url_length: base_url.len(),
        style_sheet_resource_contexts: FfiHostHandle::from_pointer(contexts.entries.as_ptr().cast()),
        style_sheet_resource_context_count: contexts.entries.len(),
        style_sheet_resource_contexts_version: contexts.version,
        media_features: FfiHostHandle::from_pointer(media_features.cast()),
        custom_property_registry: FfiHostHandle::from_pointer(
            Arc::as_ptr(&*style.custom_property_registry.borrow()).cast(),
        ),
        custom_property_registration_generation: style.custom_property_registration_generation.get(),
        custom_functions: FfiHostHandle::from_pointer(custom_functions.as_ptr().cast()),
        custom_function_count: custom_functions.len(),
        has_starting_style_rules,
    };
    LentComputationInputs {
        inputs,
        _custom_functions: custom_functions,
    }
}
