/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The compiled programs a document's style and link element sheets share where they parse to the same contents.

use super::pointer_key::{PointerKey, PointerLookup};
use super::tree::TreeScopeID;
use crate::css::media_list::MediaList;
use crate::css::parser::query_parser::FfiMediaEnvironment;
use crate::css::parser::syntax_parser::ParsedStyleSheet;
use crate::css::rule::NativeRuleList;
use crate::css::rule::compilation::compile_shared_contents;
use crate::css::rule::read::rule_list_has_anonymous_layer;
use crate::css::style_sheet::{NativeMediaEvaluationState, NativeStyleSheet, write_rule_conditions};
use crate::fast_hash::FastMap;
use crate::render_state::DocumentHost;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::Arc;

/// How many shared compiled sheets a document keeps after no tree scope holds them.
const MAX_DETACHED_SHARED_COMPILED_SHEETS: usize = 8;

pub(crate) struct SharedCompiledSheet {
    contents_lookup: PointerLookup,
    base_url: Box<[u8]>,
    contents: Rc<NativeStyleSheet>,
    sheet: u32,
    media_state: RefCell<NativeMediaEvaluationState>,
    attachment_counts: RefCell<FastMap<TreeScopeID, usize>>,
}

impl SharedCompiledSheet {
    pub(crate) fn contents(&self) -> &NativeStyleSheet {
        &self.contents
    }

    fn has_key(&self, contents_lookup: PointerLookup, base_url: &[u8]) -> bool {
        self.contents_lookup == contents_lookup && *self.base_url == *base_url
    }

    fn add_attachment(&self, tree_scope: TreeScopeID) {
        *self.attachment_counts.borrow_mut().entry(tree_scope).or_default() += 1;
    }

    fn remove_attachment(&self, tree_scope: TreeScopeID) {
        let mut counts = self.attachment_counts.borrow_mut();
        let count = counts
            .get_mut(&tree_scope)
            .expect("the sheet is attached to the tree scope");
        *count -= 1;
        if *count == 0 {
            counts.remove(&tree_scope);
        }
    }

    fn has_attachments(&self) -> bool {
        !self.attachment_counts.borrow().is_empty()
    }
}

type ContentsKey = PointerKey<Arc<ParsedStyleSheet>>;

/// The shared compiled sheets of a document, by the identity of their contents.
#[derive(Default)]
pub(crate) struct SharedCompiledSheets {
    sheets: RefCell<FastMap<ContentsKey, Vec<Rc<SharedCompiledSheet>>>>,
    /// The same sheets, by the native identity of their contents.
    by_contents: RefCell<FastMap<u64, Rc<SharedCompiledSheet>>>,
    /// The shared compiled sheets that no tree scope holds any longer, least recently detached first.
    detached: RefCell<VecDeque<Rc<SharedCompiledSheet>>>,
}

impl SharedCompiledSheets {
    fn get(&self, contents_lookup: PointerLookup, base_url: &[u8]) -> Option<Rc<SharedCompiledSheet>> {
        self.sheets
            .borrow()
            .get(&contents_lookup)?
            .iter()
            .find(|sheet| sheet.has_key(contents_lookup, base_url))
            .cloned()
    }

    fn release(&self, host: &DocumentHost, sheet: &SharedCompiledSheet) {
        super::rule_writes::style_engine_begin_sheet_rules_replacement(host, sheet.sheet);
        let declaration_block = host.next_declaration_block_version();
        // SAFETY: The host is live and on its thread.
        unsafe { super::boundary::finish_sheet_rules_replacement(host, sheet.sheet, declaration_block) };
        self.by_contents.borrow_mut().remove(&sheet.contents.identity());
        let mut sheets = self.sheets.borrow_mut();
        let variants = sheets.get_mut(&sheet.contents_lookup).expect("the sheet is shared");
        variants.retain(|variant| !std::ptr::eq(variant.as_ref(), sheet));
        if variants.is_empty() {
            sheets.remove(&sheet.contents_lookup);
        }
        if sheets.is_empty() {
            *sheets = FastMap::default();
        }
    }
}

/// Where a host lends the environment of its document to a call, which it makes with `context` and the environment.
pub type FfiWithMediaEnvironment =
    unsafe extern "C" fn(*mut c_void, *mut c_void, unsafe extern "C" fn(*mut c_void, FfiMediaEnvironment<'_>));

/// Has `sheet`, a sheet that may share its compiled program, attached to `tree_scope` take the program of the document's
/// sheets with the same contents and base URL, compiling one if none does, and answers the sheet number of the program,
/// or 0 where the sheet is to have one of its own. `with_environment` lends the document's media environment for a
/// compilation, which notes in `declares_transitions` whether a rule declares transitions.
///
/// # Safety
///
/// `with_environment` must call its callback once, with an environment that stays valid for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_style_sheet_share_compiled(
    host: &DocumentHost,
    sheet: &NativeStyleSheet,
    tree_scope: u32,
    base_url: ak::Span<'_, u8>,
    environment_context: *mut c_void,
    with_environment: FfiWithMediaEnvironment,
    declares_transitions: &mut bool,
) -> u32 {
    let tree_scope = TreeScopeID(tree_scope);
    let shared_sheets = host.shared_compiled_sheets();
    let base_url = base_url.as_slice();
    let Some(contents) = sheet.rules().shared_contents() else {
        return 0;
    };
    let contents_lookup = PointerLookup::new(&contents, ());
    let shared = if let Some(existing) = shared_sheets.get(contents_lookup, base_url) {
        // Each anonymous layer occurrence creates a distinct layer, even for identical contents.
        // Keep a separate program when another occurrence already occupies this scope.
        if existing.attachment_counts.borrow().contains_key(&tree_scope) && rule_list_has_anonymous_layer(sheet.rules())
        {
            return 0;
        }
        if !existing.has_attachments() {
            let mut detached = shared_sheets.detached.borrow_mut();
            if let Some(index) = detached.iter().position(|detached| Rc::ptr_eq(detached, &existing)) {
                detached.remove(index);
            }
        }
        existing
    } else {
        let contents_key = PointerKey::new(&contents, ());
        let contents = NativeStyleSheet::new(NativeRuleList::from_parsed(contents), MediaList::new(Arc::default()));
        let sheet_id = super::rule_writes::style_engine_add_sheet(host, super::bridge::FfiCascadeOrigin::Author);
        let shared = Rc::new(SharedCompiledSheet {
            contents_lookup,
            base_url: base_url.into(),
            contents,
            sheet: sheet_id,
            media_state: RefCell::default(),
            attachment_counts: RefCell::default(),
        });
        let mut compile = |environment: FfiMediaEnvironment<'_>| {
            *declares_transitions |= compile_shared_contents(&shared.contents, environment.borrow(), host, sheet_id);
            evaluate_media_queries(host, &shared, environment);
        };
        // SAFETY: Guaranteed by the caller.
        unsafe { lend_environment(environment_context, with_environment, &mut compile) };
        shared_sheets
            .by_contents
            .borrow_mut()
            .insert(shared.contents.identity(), shared.clone());
        shared_sheets
            .sheets
            .borrow_mut()
            .entry(contents_key)
            .or_default()
            .push(shared.clone());
        shared
    };
    shared.add_attachment(tree_scope);
    let sheet_id = shared.sheet;
    sheet.set_shared_compiled(Some(shared));
    sheet_id
}

/// # Safety
///
/// `with_environment` must call its callback once, with an environment that stays valid for the call.
unsafe fn lend_environment(
    environment_context: *mut c_void,
    with_environment: FfiWithMediaEnvironment,
    visit: &mut dyn FnMut(FfiMediaEnvironment<'_>),
) {
    unsafe extern "C" fn call(visit: *mut c_void, environment: FfiMediaEnvironment<'_>) {
        // SAFETY: The context is the visit below, for the duration of the call.
        let visit = unsafe { &mut *visit.cast::<&mut dyn FnMut(FfiMediaEnvironment<'_>)>() };
        visit(environment);
    }
    let mut visit = visit;
    // SAFETY: Guaranteed by the caller.
    unsafe { with_environment(environment_context, (&raw mut visit).cast(), call) };
}

fn evaluate_media_queries(host: &DocumentHost, shared: &SharedCompiledSheet, environment: FfiMediaEnvironment<'_>) {
    let mut conditions = Vec::new();
    shared.contents.evaluate_media_queries(
        environment.borrow(),
        &mut shared.media_state.borrow_mut(),
        &mut |identity, holds| {
            conditions.push((identity, holds));
        },
    );
    write_rule_conditions(host, conditions);
}

/// Detaches the occurrence `identity` of `sheet`, a sheet that shares a compiled program, from `tree_scope`, and keeps
/// the program for a while after no tree scope holds it.
#[unsafe(no_mangle)]
pub extern "C" fn rust_style_sheet_detach_shared_compiled(
    host: &DocumentHost,
    sheet: &NativeStyleSheet,
    tree_scope: u32,
    identity: u64,
) {
    let tree_scope = TreeScopeID(tree_scope);
    let shared = sheet.shared_compiled().expect("the sheet shares a compiled program");
    // SAFETY: The host is live and on its thread.
    unsafe { super::boundary::detach_sheet_occurrence(host, tree_scope.0, identity) };
    shared.remove_attachment(tree_scope);
    if shared.has_attachments() {
        return;
    }

    // Pages commonly insert a sheet they removed a moment ago (or a framework re-creates one with the same text).
    // Keeping the compiled sheet for a while lets that arrival attach it again instead of compiling every rule anew,
    // and since it holds the parsed contents, the parse cache answers the arriving text without parsing it again.
    let shared_sheets = host.shared_compiled_sheets();
    let mut detached = shared_sheets.detached.borrow_mut();
    detached.push_back(shared);
    if detached.len() > MAX_DETACHED_SHARED_COMPILED_SHEETS {
        let released = detached.pop_front().expect("a sheet was detached");
        drop(detached);
        shared_sheets.release(host, &released);
    }
}

/// Has `sheet` stop naming the compiled program it shared.
#[unsafe(no_mangle)]
pub extern "C" fn rust_style_sheet_unshare_compiled(sheet: &NativeStyleSheet) {
    sheet.set_shared_compiled(None);
}

/// Evaluates the media queries of the document's shared compiled sheets, each in the environment `with_environment` lends.
///
/// # Safety
///
/// As for [`rust_style_sheet_share_compiled`]; `with_environment` must not destroy the host.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_style_sheets_evaluate_shared_compiled_media(
    host: &DocumentHost,
    environment_context: *mut c_void,
    with_environment: FfiWithMediaEnvironment,
) {
    let sheets: Vec<_> = host
        .shared_compiled_sheets()
        .sheets
        .borrow()
        .values()
        .flatten()
        .cloned()
        .collect();
    for shared in sheets {
        let mut evaluate = |environment: FfiMediaEnvironment<'_>| evaluate_media_queries(host, &shared, environment);
        // SAFETY: Guaranteed by the caller.
        unsafe { lend_environment(environment_context, with_environment, &mut evaluate) };
    }
}

/// The native identity and base URL of the contents `sheet` takes its compiled program from, if it shares one. The URL
/// stays valid while the sheet shares the program.
#[unsafe(no_mangle)]
pub extern "C" fn rust_style_sheet_shared_compiled_contents(
    sheet: &NativeStyleSheet,
    identity: &mut u64,
    base_url: &mut *const u8,
    base_url_length: &mut usize,
) -> bool {
    let Some(shared) = sheet.shared_compiled() else {
        return false;
    };
    *identity = shared.contents.identity();
    *base_url = shared.base_url.as_ptr();
    *base_url_length = shared.base_url.len();
    true
}

/// The rules of the document's shared compiled sheet whose contents have the native identity `identity`, or null.
#[unsafe(no_mangle)]
pub extern "C" fn rust_style_sheet_shared_compiled_rules(host: &DocumentHost, identity: u64) -> *const NativeRuleList {
    host.shared_compiled_sheets()
        .by_contents
        .borrow()
        .get(&identity)
        .map_or(std::ptr::null(), |shared| {
            Rc::into_raw(shared.contents.shared_rules().clone())
        })
}
