/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The document computation inputs the host lends the engine for a style update.

use super::bridge::{
    FfiCustomFunctionEntry, FfiDocumentStyleComputationInputs, FfiHostHandle, FfiStyleSheetResourceContextEntry,
};
use super::rule_cache::add_custom_functions_of_scope;
use super::scope_sheets::{
    FfiNonAuthorSheets, FfiScopeSheets, for_each_sheet, non_author_sheets, parent_style_scope,
    publish_rule_caches_of_document, style_engine_tree_scope, with_rule_cache,
};
use super::sheet_input::{host_of, with_base_url};
use super::style_computer::media_features_for_style_update;
use crate::css::style_sheet::{NativeStyleSheet, NativeStyleSheetFlag};
use crate::dom::document_shadow_roots::shadow_roots;
use crate::dom::entry_node::EntryNode;
use crate::dom::node::NodeCell;
use crate::dom::node_ref::NodeRef;
use crate::fast_hash::FastSet;
use std::ffi::c_void;
use std::sync::Arc;

unsafe extern "C" {
    /// Fills in the inputs that C++ keeps of `document`, which `inputs` borrows from until the document changes.
    fn web_css_fill_document_computation_inputs(document: &NodeCell, inputs: &mut FfiDocumentStyleComputationInputs);
    /// Calls `call` with the API base URL of the relevant settings object of `document`.
    fn web_css_lend_api_base_url(
        document: &NodeCell,
        context: *mut c_void,
        call: unsafe extern "C" fn(*mut c_void, ak::Span<'_, u8>),
    );
    /// Whether the sheet has neither a base URL nor a location of its own, and `document` owns it.
    fn web_css_sheet_resolves_against_api_base_url(companion: *const c_void, document: &NodeCell) -> bool;
}

/// The resource contexts of the document's style sheets as the last transaction was lent them, and what they were
/// collected against. A document can have a shadow root, and a sheet, per element, so they are collected again only once
/// either has moved on.
pub(super) struct StyleSheetResourceContexts {
    /// What the entries borrow.
    base_urls: Vec<Box<[u8]>>,
    entries: Vec<FfiStyleSheetResourceContextEntry>,
    style_sheet_set_generation: u64,
    document_api_base_url: Box<[u8]>,
    version: u64,
}

impl StyleSheetResourceContexts {
    fn append(&mut self, source_identity: u64, base_url: Box<[u8]>, origin_clean: bool) {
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
        // SAFETY: The state of the sheet is live, as is the document.
        let base_url = if unsafe { web_css_sheet_resolves_against_api_base_url(sheet.companion(), document.cell()) } {
            self.document_api_base_url.clone()
        } else {
            let mut base_url = Box::default();
            with_base_url(sheet, None, &mut |lent| base_url = lent.into());
            base_url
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

    fn collect(document: NodeRef, document_api_base_url: Box<[u8]>, version: u64) -> Self {
        let mut contexts = Self {
            base_urls: Vec::new(),
            entries: Vec::new(),
            style_sheet_set_generation: document.document_core().style_sheet_set_generation(),
            document_api_base_url,
            version,
        };
        let mut collected = FastSet::default();
        let mut collect = |sheet: &NativeStyleSheet| contexts.collect_sheet(document, sheet, &mut collected);
        non_author_sheets(document, FfiNonAuthorSheets::UserAgent, &mut collect);
        non_author_sheets(document, FfiNonAuthorSheets::User, &mut collect);
        for_each_sheet(document, FfiScopeSheets::Active, &mut collect);
        for shadow_root in shadow_roots(document) {
            for_each_sheet(shadow_root, FfiScopeSheets::Active, &mut collect);
        }
        contexts
    }
}

fn api_base_url(document: NodeRef) -> Box<[u8]> {
    unsafe extern "C" fn copy(result: *mut c_void, url: ak::Span<'_, u8>) {
        // SAFETY: The context is the result below, for the duration of the call.
        unsafe { *result.cast::<Box<[u8]>>() = url.as_slice().into() };
    }
    let mut result = Box::<[u8]>::default();
    // SAFETY: The document is live, and the result outlives the call.
    unsafe { web_css_lend_api_base_url(document.cell(), (&raw mut result).cast(), copy) };
    result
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
pub struct LentComputationInputs {
    pub(super) inputs: FfiDocumentStyleComputationInputs,
    /// What the inputs borrow.
    _custom_functions: Vec<FfiCustomFunctionEntry>,
}

/// Gathers the computation inputs of `document` for the call that takes them, which must come before anything changes
/// the document.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_gather_computation_inputs(document: EntryNode<'_>) -> *mut LentComputationInputs {
    let (_, document) = document.enter();
    let host = host_of(document);
    let memo = host.engine_memo();
    publish_rule_caches_of_document(document);

    let document_api_base_url = api_base_url(document);
    let mut contexts = memo.style_sheet_resource_contexts.borrow_mut();
    let contexts = match &mut *contexts {
        Some(contexts)
            if contexts.style_sheet_set_generation == document.document_core().style_sheet_set_generation()
                && contexts.document_api_base_url == document_api_base_url =>
        {
            contexts
        }
        contexts => {
            let version = contexts.as_ref().map_or(0, |contexts| contexts.version) + 1;
            contexts.insert(StyleSheetResourceContexts::collect(
                document,
                document_api_base_url,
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

    let mut inputs = FfiDocumentStyleComputationInputs {
        content_blocker_sheet: host.non_author_sheets().content_blocker_sheet(),
        in_quirks_mode: document.document_core().in_quirks_mode(),
        viewport_width: viewport_size.width,
        viewport_height: viewport_size.height,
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
        ..Default::default()
    };
    // SAFETY: The document is live.
    unsafe { web_css_fill_document_computation_inputs(document.cell(), &mut inputs) };
    Box::into_raw(Box::new(LentComputationInputs {
        inputs,
        _custom_functions: custom_functions,
    }))
}
