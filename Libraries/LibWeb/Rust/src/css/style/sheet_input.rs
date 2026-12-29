/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a document's style engine hears of its style sheets: a sheet attaching to a tree scope and leaving it, its rules
//! compiling into the sheet's program, and its rules changing in every engine that holds a copy of them.

use super::boundary::StyleChange;
use super::bridge::FfiCascadeOrigin;
use super::document_style::note_matching_dark_color_scheme_query;
use super::index::StyleAtomID;
use super::non_author_sheets::{FfiNonAuthorSheetsKey, FfiPrepareNonAuthorSheets};
use super::pipeline::rule_store::SheetID;
use super::sheet_owners::SHEET_ENGINE_COMPILED_STYLE_SHEET_IS_UNSHAREABLE;
use super::tree::TreeScopeID;
use crate::css::media_features::MediaFeatureEnvironment;
use crate::css::media_list::MediaQueries;
use crate::css::parser::query_parser::FfiMediaEnvironment;
use crate::css::rule::compilation::{
    CompilationHost, NativeCompilationPurpose, NativeStylePublication, style_sheet_compile,
    user_agent_style_sheet_publish,
};
use crate::css::rule::read::RuleRef;
use crate::css::rule::{NativeRule, NativeRuleType};
use crate::css::style_sheet::{
    NativeStyleSheet, NativeStyleSheetFlag, NativeStyleSheetMediaEvaluation, NativeStyleSheetMediaState,
};
use crate::dom::bindings::OnMainThread;
use crate::dom::node::NodeCell;
use crate::dom::node_core::DOCUMENT_IS_HTML_DOCUMENT;
use crate::dom::node_ref::NodeRef;
use crate::fast_hash::{FastMap, FastSet};
use crate::render_state::{ArenaChange, DocumentHost};
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::rc::{Rc, Weak};
use std::sync::OnceLock;

crate::stage::main_thread_ffi_entries!(without_host);

/// What reads a media environment.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaEnvironmentReaders {
    /// The @media rules of the document.
    MediaRules,
    /// The MediaQueryLists of the document, and the media attributes of its elements.
    MediaQueryLists,
}

unsafe extern "C" {
    fn web_css_flush_deferred_style_change_event(document: &NodeCell);
    /// Submits what was recorded of `document` to its style engine and flushes it.
    fn web_css_flush_style_engine(document: &NodeCell);
    /// The Layout::RustFFI::DocumentHost of the style engine of `document`.
    fn web_css_style_engine_host(document: &NodeCell) -> *const c_void;
    /// Lends the media environment of `document` to `call`, which it makes with `context`. What `readers` read of the
    /// viewport narrows the sizes over which they answer the same.
    fn web_css_lend_media_environment(
        document: &NodeCell,
        readers: MediaEnvironmentReaders,
        context: *mut c_void,
        call: unsafe extern "C" fn(*mut c_void, FfiMediaEnvironment<'_>),
    );
    /// Takes in the subtrees that wait to arrive in `document`, under a read of its render state.
    fn web_css_take_in_pending_style_arrivals(document: &NodeCell);
    /// Notes that script asked for a dark color scheme with a media query that matches `document`.
    /// Whether the render owner takes the rules of a sheet in beside the host as `document` parses: until its first
    /// style update, while it has a navigable.
    fn web_css_streams_rule_writes(document: &NodeCell) -> bool;
    /// Lends the base URL the resources of the sheet whose state is `companion` resolve against, as UTF-8, to `call`,
    /// which it makes with `context`. That of a sheet with none is the base URL of `document`, or empty where null.
    fn web_css_sheet_lend_base_url(
        companion: *const c_void,
        document: Option<&NodeCell>,
        context: *mut c_void,
        call: unsafe extern "C" fn(*mut c_void, ak::Span<'_, u8>),
    );
    fn web_css_sheet_recalculate_rule_caches(companion: *const c_void);
}

/// What the host keeps of the sheets of its document beside their own state.
#[derive(Default)]
pub(crate) struct SheetInputs {
    /// The sheets whose rules the engine names as their source, by their native identity, for DevTools.
    sources: RefCell<FastMap<u64, Weak<NativeStyleSheet>>>,
    /// How many sources there may be before those of dead sheets are dropped.
    sources_to_prune_at: Cell<usize>,
    /// The sheet number of each constructed sheet the document ever adopted, by its native identity. A constructed
    /// sheet compiles once in each document that adopts it, so the number is the document's. A page that still holds a
    /// sheet can adopt it again, so its rules stay compiled until its state dies.
    constructed: RefCell<FastMap<u64, (Weak<NativeStyleSheet>, u32)>>,
    /// How many constructed sheets there may be before the rules of those whose state died are let go of.
    constructed_to_prune_at: Cell<usize>,
    /// Whether the engine last heard that the document was an HTML document.
    is_html_document: Cell<bool>,
    /// Lives as long as the document, which the sheets that keep what their media queries held in it tell by.
    media_states_token: Rc<()>,
    /// The identity the last counter style registry of a style scope of the document took.
    counter_style_environment_identity: Cell<u64>,
}

impl SheetInputs {
    pub(super) fn next_counter_style_environment_identity(&self) -> u64 {
        let identity = self.counter_style_environment_identity.get() + 1;
        self.counter_style_environment_identity.set(identity);
        identity
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum FfiSheetFontsChange {
    Rules,
    MediaQueries,
    Enabled,
    Disabled,
    OwnersChanged,
    OwnerAddedLoadingFonts,
    OwnerRemovedUnloadingFonts,
    /// The order of the sheets of the document changed, whichever the sheet is.
    ConnectedFontOrder,
}

/// Whether a sheet that joins or leaves a style scope is recorded with the style engine now, or later by the caller.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum RecordInEngine {
    No,
    Yes,
}

/// The host of the style engine of `document`, which the document makes where it has none yet. The core of a document
/// names the host only once the engine tracks its tree.
pub(crate) fn host_of(document: NodeRef) -> &'static DocumentHost {
    let host = match document.document_core().style_engine_host() {
        Some(host) => std::ptr::from_ref(host),
        // SAFETY: The document is live.
        None => unsafe { web_css_style_engine_host(document.cell()) }.cast::<DocumentHost>(),
    };
    // SAFETY: The host lives as long as its document, which the caller holds.
    unsafe { &*host }
}

/// # Safety
///
/// `cell` must be a live node, and the call made on the main thread.
pub(super) unsafe fn node(cell: &NodeCell) -> NodeRef {
    // SAFETY: Guaranteed by the caller.
    NodeRef::from_cell(cell, &unsafe { main_thread() })
}

pub(crate) fn flush_deferred_style_change_event(document: NodeRef) {
    if document.document_core().may_have_deferred_style_change_event() {
        // SAFETY: The document is live.
        unsafe { web_css_flush_deferred_style_change_event(document.cell()) };
    }
}

pub(crate) fn take_in_pending_style_arrivals(document: NodeRef) {
    // SAFETY: The document is live.
    unsafe { web_css_take_in_pending_style_arrivals(document.cell()) };
}

pub(crate) fn flush_style_engine(document: NodeRef) {
    // SAFETY: The document is live.
    unsafe { web_css_flush_style_engine(document.cell()) };
}

pub(super) fn with_media_environment(
    document: NodeRef,
    readers: MediaEnvironmentReaders,
    visit: &mut dyn FnMut(FfiMediaEnvironment<'_>),
) {
    unsafe extern "C" fn call(visit: *mut c_void, environment: FfiMediaEnvironment<'_>) {
        // SAFETY: The context is the visit below, for the duration of the call.
        let visit = unsafe { &mut *visit.cast::<&mut dyn FnMut(FfiMediaEnvironment<'_>)>() };
        visit(environment);
    }
    let mut visit = visit;
    // SAFETY: The document is live, and the visit outlives the call.
    unsafe {
        web_css_lend_media_environment(document.cell(), readers, (&raw mut visit).cast(), call);
    }
}

/// The media features of the window of `document`, or none where it has no window.
pub(super) fn media_features(document: NodeRef) -> Option<MediaFeatureEnvironment> {
    let mut features = None;
    with_media_environment(document, MediaEnvironmentReaders::MediaRules, &mut |environment| {
        features = environment.features().copied();
    });
    features
}

/// Whether `queries` match `document`. A list of script's, which `is_of_script` says they are of, turns off the forced
/// dark colors of a document it asked for a dark color scheme, where a query that does matches.
pub fn media_queries_match_document(
    cx: impl OnMainThread,
    document: &NodeCell,
    queries: &MediaQueries,
    is_of_script: bool,
) -> bool {
    let (_, document) = crate::dom::bindings::main_thread_and_node(cx, document);
    let mut matches = false;
    let mut matches_dark_color_scheme = false;
    with_media_environment(document, MediaEnvironmentReaders::MediaQueryLists, &mut |environment| {
        matches = queries.evaluate(
            environment.borrow(),
            is_of_script.then_some(&mut matches_dark_color_scheme),
        );
    });
    if matches_dark_color_scheme {
        note_matching_dark_color_scheme_query(document);
    }
    matches
}

fn queue_style_change(host: &DocumentHost, change: StyleChange) {
    host.queue_change(ArenaChange::Style(change));
}

/// The sheet the host numbered `sheet_id`, which names none where it is 0.
fn sheet_number(sheet_id: u32) -> Option<SheetID> {
    sheet_id.checked_sub(1).map(SheetID)
}

/// Attaches the sheet the host numbered `sheet_id` to `tree_scope` before the sheet numbered `successor`, or last.
pub(crate) fn attach_sheet(host: &DocumentHost, sheet_id: u32, tree_scope: TreeScopeID, successor: u32) {
    if let Some(sheet) = sheet_number(sheet_id) {
        queue_style_change(
            host,
            StyleChange::AttachSheet {
                sheet,
                tree_scope,
                before_sheet: sheet_number(successor),
            },
        );
    }
}

pub(super) fn tree_scope_of(host: &DocumentHost, document_or_shadow_root: NodeRef) -> TreeScopeID {
    host.engine_memo().style_nodes.tree_scope_of(document_or_shadow_root)
}

fn sheet_id_for(host: &DocumentHost, sheet: &NativeStyleSheet) -> u32 {
    if sheet.constructed() {
        return host
            .sheet_inputs()
            .constructed
            .borrow()
            .get(&sheet.identity())
            .map_or(0, |&(_, sheet_id)| sheet_id);
    }
    sheet.engine.engine_sheet_id.get()
}

fn set_sheet_id_for(host: &DocumentHost, sheet: &NativeStyleSheet, sheet_id: u32) {
    if !sheet.constructed() {
        sheet.engine.engine_sheet_id.set(sheet_id);
        return;
    }
    host.sheet_inputs()
        .constructed
        .borrow_mut()
        .entry(sheet.identity())
        .and_modify(|entry| entry.1 = sheet_id)
        .or_insert_with(|| (Rc::downgrade(&sheet.retained()), sheet_id));
}

/// Has the engine let go of the rules of the sheet the host numbered `sheet_id`, which no tree scope holds any longer.
pub(super) fn release_sheet_rules(host: &DocumentHost, sheet_id: u32) {
    super::rule_writes::begin_sheet_rules_replacement(host, sheet_id);
    let declaration_block = host.next_declaration_block_version();
    if let Some(sheet) = sheet_number(sheet_id) {
        queue_style_change(
            host,
            StyleChange::FinishSheetRulesReplacement {
                sheet,
                declaration_block,
            },
        );
    }
}

/// Lets go of the rules of the constructed sheets whose state died, once there are twice as many sheets as were alive
/// when it last did.
fn release_rules_of_dead_constructed_sheets(host: &DocumentHost) {
    let inputs = host.sheet_inputs();
    let mut constructed = inputs.constructed.borrow_mut();
    if constructed.len() < inputs.constructed_to_prune_at.get() {
        return;
    }
    let mut dead = Vec::new();
    constructed.retain(|_, (sheet, sheet_id)| {
        let is_alive = sheet.upgrade().is_some_and(|sheet| !sheet.companion().is_null());
        if !is_alive {
            dead.push(*sheet_id);
        }
        is_alive
    });
    inputs.constructed_to_prune_at.set((constructed.len() * 2).max(8));
    drop(constructed);
    for sheet_id in dead {
        release_sheet_rules(host, sheet_id);
    }
}

fn register_sheet_source(host: &DocumentHost, sheet: &NativeStyleSheet) {
    let inputs = host.sheet_inputs();
    let mut sources = inputs.sources.borrow_mut();
    if !sources.contains_key(&sheet.identity()) && sources.len() >= inputs.sources_to_prune_at.get() {
        sources.retain(|_, sheet| sheet.strong_count() != 0);
        inputs.sources_to_prune_at.set((sources.len() * 2).max(8));
    }
    sources.insert(sheet.identity(), Rc::downgrade(&sheet.retained()));
}

// https://html.spec.whatwg.org/multipage/semantics-other.html#case-sensitivity-of-selectors
// A handful of attribute names compare their values ASCII case-insensitively, but only on an HTML element in an HTML
// document. The element half is the namespace each element already publishes; this is the document half, and a selector
// is compiled against it, so it has to be said before any rule is.
fn publish_document_kind(host: &DocumentHost, document: NodeRef) {
    let is_html = document.document_core().flags() & DOCUMENT_IS_HTML_DOCUMENT != 0;
    if host.sheet_inputs().is_html_document.replace(is_html) == is_html {
        return;
    }
    let namespace_atom = if is_html {
        // SAFETY: The namespace is a live fly string.
        unsafe { super::host_atoms::intern(host, crate::namespace::HTML.raw_identity()) }
    } else {
        StyleAtomID::NONE
    };
    queue_style_change(host, StyleChange::SetHtmlElementNamespace { namespace_atom });
}

// https://drafts.csswg.org/css-cascade-6/#scope-atrule
// An `@scope` with no `<scope-start>` roots at an element rather than at a selector, so nothing the compiler reads says
// where it is. Resolving it here is the same walk the matcher makes, and the engine names the answer by identity.
const IMPLICIT_SCOPE_ROOT_OF_THE_CONTAINING_TREE: u32 = 0xffff_ffff;

fn implicit_scope_root(sheet: &NativeStyleSheet) -> u32 {
    // If no <scope-start> is specified, the scoping root is the parent element of the owner node of the stylesheet
    // where the @scope rule is defined.
    if let Some(parent) = sheet
        .engine
        .owner_node()
        .and_then(NodeRef::parent)
        .filter(|parent| parent.is_element())
    {
        return parent.style_node_id().map_or(0, |node| node.raw());
    }
    // If no such element exists and the containing node tree is a shadow tree, then the scoping root is the shadow
    // host; otherwise it is the root of the containing node tree. Which of those holds is a property of the scope a
    // sheet is being asked in rather than of the sheet - one constructed sheet can be adopted into several - so the
    // engine resolves it while matching.
    IMPLICIT_SCOPE_ROOT_OF_THE_CONTAINING_TREE
}

/// Has the style scope of each owner of `sheet` in `document` publish its cascade layer order.
fn publish_layer_order_for_sheet(sheet: &NativeStyleSheet, document: NodeRef) {
    let mut index = 0;
    while index < sheet.engine.owners.len() {
        let owner = sheet.engine.owners.get(index);
        if owner.document() == document && super::scope_sheets::may_have_layer_order_with(owner, sheet) {
            super::scope_sheets::publish_cascade_layer_order(owner, None);
        }
        index += 1;
    }
}

fn invalidate_counter_style_caches(sheet: &NativeStyleSheet, document: Option<NodeRef>) {
    let mut index = 0;
    while index < sheet.engine.owners.len() {
        let owner = sheet.engine.owners.get(index);
        if document.is_none_or(|document| owner.document() == document) {
            super::scope_sheets::invalidate_counter_style_cache(owner);
        }
        index += 1;
    }
}

fn note_css_transitions_may_observe_style_changes(document: NodeRef) {
    host_of(document)
        .engine_memo()
        .css_transitions_may_observe_style_changes
        .set(true);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MayNameLayers {
    No,
    Yes,
}

fn compile_rules_into(
    host: &DocumentHost,
    document: NodeRef,
    sheet_id: u32,
    sheet: &NativeStyleSheet,
    rule_identity: u64,
    purpose: NativeCompilationPurpose,
    may_name_layers: MayNameLayers,
) {
    // An implicit scope is named by its root's identity, which a root still waiting to arrive takes first.
    if crate::css::rule::read::rule_list_has_implicit_scope(sheet.rules()) {
        take_in_pending_style_arrivals(document);
    }
    let compilation = CompilationHost {
        implicit_scope_root: &implicit_scope_root,
        visit_rule: &|source, rule, _, result| {
            if purpose == NativeCompilationPurpose::Selectors && result.published {
                document.document_core().bump_style_environment_version();
            }
            if result.declares_transitions {
                note_css_transitions_may_observe_style_changes(document);
            }
            if rule.rule_type() == NativeRuleType::CounterStyle {
                invalidate_counter_style_caches(source, None);
            }
            if result.published {
                register_sheet_source(host, source);
            }
        },
    };
    let publication = NativeStylePublication { host, sheet: sheet_id };
    with_media_environment(document, MediaEnvironmentReaders::MediaRules, &mut |environment| {
        // SAFETY: The publication names the live host of the document and a sheet of its engine.
        unsafe { style_sheet_compile(sheet, rule_identity, purpose, environment, compilation, &publication) };
    });
    // OPTIMIZATION: The layer order is made from every rule of every sheet of the scope. Rules that name no layer leave
    //               it as it is.
    if purpose == NativeCompilationPurpose::Rules && may_name_layers == MayNameLayers::Yes {
        publish_layer_order_for_sheet(sheet, document);
    }
}

fn publish_user_agent_sheet(sheet: &NativeStyleSheet, document: NodeRef) {
    with_media_environment(document, MediaEnvironmentReaders::MediaRules, &mut |environment| {
        user_agent_style_sheet_publish(sheet, environment);
    });
}

// A constructed sheet compiles once per adopting document, so a mutation to it has to be replayed into every document
// engine holding a copy; every other sheet has exactly one owning document.
fn for_each_document_with_engine_copy(sheet: &NativeStyleSheet, mut callback: impl FnMut(NodeRef)) {
    if !sheet.constructed() {
        if let Some(document) = sheet.owning_document() {
            callback(document);
        }
        return;
    }
    let owner_count = sheet.engine.owners.len();
    if owner_count == 0 {
        // A constructed sheet remains bound to its constructor document while it is not adopted. Keep that document's
        // compiled copy synchronized so reattachment can reuse it.
        if let Some(document) = sheet.engine.constructor_document() {
            callback(document);
        }
        return;
    }
    let first_document = sheet.engine.owners.get(0).document();
    if (1..owner_count).all(|index| sheet.engine.owners.get(index).document() == first_document) {
        callback(first_document);
        return;
    }
    // SAFETY: Sheets are recorded on the main thread.
    unsafe {
        crate::dom::rooted_nodes::with_rooted_node_list(|documents| {
            let mut seen = FastSet::default();
            for index in 0..owner_count {
                let document = sheet.engine.owners.get(index).document();
                if seen.insert(document.pointer().compressed()) {
                    documents.push(document);
                }
            }
            for index in 0..documents.len() {
                callback(documents.get(index));
            }
        });
    }
}

pub(super) fn flush_deferred_style_change_events_for_sheet(sheet: &NativeStyleSheet) {
    for_each_document_with_engine_copy(sheet, flush_deferred_style_change_event);
}

fn sheet_can_share_compiled_style_sheet(sheet: &NativeStyleSheet) -> bool {
    if sheet.constructed() || sheet.engine.flag(SHEET_ENGINE_COMPILED_STYLE_SHEET_IS_UNSHAREABLE) {
        return false;
    }
    if sheet.is_in_import_graph() {
        return false;
    }
    if !sheet.engine.title.is_empty() || sheet.rules().shared_contents().is_none() {
        return false;
    }
    // NB: A link loads a sheet of its own, but the parse cache answers the same text with the same contents, as it does
    //     for style elements: components commonly link each shadow tree to one sheet.
    use crate::dom::node_class::NodeClassId;
    let Some(owner_node) = sheet.engine.owner_node() else {
        return false;
    };
    let class_id = owner_node.class_id();
    if !(class_id.is_a(NodeClassId::HTMLStyleElement)
        || class_id.is_a(NodeClassId::SVGStyleElement)
        || class_id.is_a(NodeClassId::HTMLLinkElement))
    {
        return false;
    }
    !crate::css::rule::read::rule_list_has_implicit_scope(sheet.rules())
}

fn share_compiled_style_sheet(
    host: &DocumentHost,
    sheet: &NativeStyleSheet,
    tree_scope: TreeScopeID,
    document: NodeRef,
) -> u32 {
    if !sheet_can_share_compiled_style_sheet(sheet) {
        return 0;
    }
    let mut declares_transitions = false;
    let mut sheet_id = 0;
    let mut share = |base_url: &[u8]| {
        sheet_id = super::shared_sheets::share_compiled(
            host,
            sheet,
            tree_scope,
            base_url,
            &mut |compile| with_media_environment(document, MediaEnvironmentReaders::MediaRules, compile),
            &mut declares_transitions,
        );
    };
    with_base_url(sheet, Some(document), &mut share);
    if declares_transitions {
        note_css_transitions_may_observe_style_changes(document);
    }
    sheet_id
}

/// Lends the base URL the resources of `sheet` resolve against to `visit`, see web_css_sheet_lend_base_url().
pub(super) fn with_base_url(sheet: &NativeStyleSheet, document: Option<NodeRef>, visit: &mut dyn FnMut(&[u8])) {
    unsafe extern "C" fn call(visit: *mut c_void, base_url: ak::Span<'_, u8>) {
        // SAFETY: The context is the visit below, for the duration of the call.
        let visit = unsafe { &mut *visit.cast::<&mut dyn FnMut(&[u8])>() };
        visit(base_url.as_slice());
    }
    let mut visit = visit;
    // SAFETY: The state of the sheet is live, as is the document.
    unsafe {
        web_css_sheet_lend_base_url(
            sheet.companion(),
            document.as_ref().map(|document| document.cell()),
            (&raw mut visit).cast(),
            call,
        );
    }
}

fn stop_sharing_compiled_style_sheet(main_thread: &mut crate::stage::MainThread<'_>, sheet: &NativeStyleSheet) -> bool {
    if !sheet.shares_compiled_style_sheet() {
        return false;
    }
    flush_deferred_style_change_events_for_sheet(sheet);
    // The flush stopped sharing the sheet already.
    if !sheet.shares_compiled_style_sheet() {
        return true;
    }
    sheet
        .engine
        .set_flag(SHEET_ENGINE_COMPILED_STYLE_SHEET_IS_UNSHAREABLE, true);
    crate::dom::rooted_nodes::with_rooted_nodes(main_thread, |_, owners| {
        let mut tree_scopes = Vec::with_capacity(sheet.engine.owners.len());
        for index in 0..sheet.engine.owners.len() {
            let owner = sheet.engine.owners.get(index);
            owners.push(owner);
            tree_scopes.push(tree_scope_of(host_of(owner.document()), owner).0);
        }
        // A sheet that shares a program is not constructed, so its owners are all in one document.
        let host = (!owners.is_empty()).then(|| host_of(owners.get(0).document()));
        super::shared_sheets::detach_occurrences(host, sheet, &tree_scopes, sheet.occurrence_id(), false);
        sheet.set_shares_compiled_style_sheet(false);
        sheet.engine.engine_sheet_id.set(0);
        for index in 0..owners.len() {
            let owner = owners.get(index);
            let following = super::scope_sheets::following_sheet(owner, sheet);
            record_stylesheet_attached(sheet, owner, following.as_deref());
            // NB: The sheet shares no program, so it is no imported sheet: its rules are its own.
            record_stylesheet_conditions(sheet.compiled_sheet().as_deref(), sheet, owner, sheet.conditions_hold());
        }
    });
    true
}

/// Stops `sheet` sharing a program, which compiles it anew, or else calls `change` with the host of each document whose
/// engine holds a copy of it and its sheet number there, once the document flushed what it defers.
fn for_each_engine_copy(sheet: &NativeStyleSheet, mut change: impl FnMut(&DocumentHost, NodeRef, u32)) {
    // SAFETY: Sheets are recorded on the main thread.
    if stop_sharing_compiled_style_sheet(&mut unsafe { main_thread() }, sheet) {
        return;
    }
    for_each_document_with_engine_copy(sheet, |document| {
        flush_deferred_style_change_event(document);
        let host = host_of(document);
        let sheet_id = sheet_id_for(host, sheet);
        if sheet_id != 0 {
            change(host, document, sheet_id);
        }
    });
}

/// Whether the first owner of `sheet` is of the document of `document_or_shadow_root`, which does not own the sheet yet.
/// A shadow root that brings its sheets along from another document owns them already.
fn another_scope_of_document_owns(sheet: &NativeStyleSheet, document_or_shadow_root: NodeRef) -> bool {
    sheet.position_of_owner(document_or_shadow_root).is_none()
        && !sheet.engine.owners.is_empty()
        && sheet.engine.owners.get(0).document() == document_or_shadow_root.document()
}

pub(super) fn record_stylesheet_attached(
    sheet: &NativeStyleSheet,
    document_or_shadow_root: NodeRef,
    before: Option<&NativeStyleSheet>,
) {
    let document = document_or_shadow_root.document();
    flush_deferred_style_change_event(document);
    // The attachment may compile the sheet's rules into a shared snapshot, whose native sheet they then name.
    document.document_core().note_style_sheet_set_change();
    let host = host_of(document);
    publish_document_kind(host, document);
    let mut sheet_id = sheet_id_for(host, sheet);
    let first_attachment = sheet_id == 0;
    let tree_scope = tree_scope_of(host, document_or_shadow_root);
    if first_attachment {
        if sheet.constructed() {
            release_rules_of_dead_constructed_sheets(host);
        }
        sheet_id = share_compiled_style_sheet(host, sheet, tree_scope, document);
        if sheet_id != 0 {
            sheet.set_shares_compiled_style_sheet(true);
        } else {
            sheet_id = super::rule_writes::add_sheet(host, FfiCascadeOrigin::Author);
        }
        set_sheet_id_for(host, sheet, sheet_id);
    }
    // A sheet attached to a shadow root is bounded by the tree it decides in, and what bounds it is that tree's root.
    // Attaching the root to its host numbers the scope but puts nothing in it, so a component that attaches and then
    // adopts - which is the ordinary order - would name a scope the engine cannot place and be answered for with the
    // whole document.
    if document_or_shadow_root.is_shadow_root() {
        super::arrival_walk::identity_of_shadow_root(host, document_or_shadow_root);
    }

    // Naming the successor rather than a position is what lets the engine keep order as tokens: an insertion writes one
    // label and renumbers nothing.
    let conditions_at_attachment = sheet.conditions_hold();
    if let Some(sheet_id) = sheet_number(sheet_id) {
        queue_style_change(
            host,
            StyleChange::AttachSheetOccurrence {
                sheet: sheet_id,
                tree_scope,
                identity: sheet.occurrence_id(),
                before: before.map_or(0, NativeStyleSheet::occurrence_id),
                conditions_hold: conditions_at_attachment,
            },
        );
    }

    // A constructed sheet can be configured before anything adopts it, so attachment is its first opportunity to
    // publish the condition state.
    if sheet.constructed() {
        // OPTIMIZATION: What the media queries in a sheet hold is the same for every scope of the document. Once a scope
        //               of it has the sheet, each change of the media environment or of the sheet evaluates them again.
        // NB: Whether the media list of the sheet itself matches is kept once for all documents. So, another document can
        //     have evaluated it last, unless the list is empty, which matches in every document.
        if sheet.media().length() != 0 || !another_scope_of_document_owns(sheet, document_or_shadow_root) {
            evaluate_media_queries(sheet, document);
        }
        let conditions_hold = sheet.conditions_hold();
        if conditions_hold != conditions_at_attachment || sheet_id == 0 {
            queue_style_change(
                host,
                StyleChange::SetSheetOccurrenceConditions {
                    tree_scope,
                    identity: sheet.occurrence_id(),
                    conditions_hold,
                },
            );
        }
    }

    // Layer ranks belong to the attachment's tree scope. Publishing them while attaching keeps the first transaction
    // for a new shadow tree from matching with the document scope's order. The rule-cache build is too late: it can
    // happen while consuming that transaction's answers.
    super::scope_sheets::publish_cascade_layer_order(document_or_shadow_root, Some(sheet));

    // A sheet arrives with a condition state, and that state is otherwise only published when it moves. A constructed
    // sheet is built disabled or given media before anything adopts it, with no scope to publish either to, so an
    // attachment is where the engine hears them - and its media has never been evaluated against a document before
    // this either. A sheet in a style sheet list is announced by the list, which does this for itself.
    // A sheet's rules belong to the sheet, not to an attachment. Compiling them again when the same sheet is adopted
    // into a second scope, or moved from one to another, would give it two copies of every rule.
    if !first_attachment {
        return;
    }
    // NB: The rules of a sheet that shares its program were compiled as it began to share it.
    if !sheet.shares_compiled_style_sheet() {
        compile_rules_into(
            host,
            document,
            sheet_id,
            sheet,
            0,
            NativeCompilationPurpose::Rules,
            MayNameLayers::Yes,
        );
    }

    // OPTIMIZATION: Until a document's first style update, the render owner has nothing else to do for it, so it takes
    //               each sheet's rules in as the sheet arrives, beside the parser, rather than the first style update
    //               waiting while it takes in every sheet the document parsed.
    // SAFETY: The document is live.
    if unsafe { web_css_streams_rule_writes(document.cell()) } {
        super::rule_writes::style_engine_stream_rule_writes(host);
    }
}

/// Attaches `sheet`, the dynamic view transition sheet of `document`, in the user agent origin after every other sheet.
/// Unlike the user agent sheets, which the process keeps, it is the document's own and changes: its rules are compiled
/// for the document, and a change to them is recorded as for an author sheet.
pub(super) fn record_view_transition_sheet_attached(sheet: &NativeStyleSheet, document: NodeRef) {
    flush_deferred_style_change_event(document);
    document.document_core().note_style_sheet_set_change();
    let host = host_of(document);
    publish_document_kind(host, document);
    let sheet_id = super::rule_writes::add_sheet(host, FfiCascadeOrigin::UserAgent);
    set_sheet_id_for(host, sheet, sheet_id);
    attach_sheet(host, sheet_id, TreeScopeID::DOCUMENT, 0);
    compile_rules_into(
        host,
        document,
        sheet_id,
        sheet,
        0,
        NativeCompilationPurpose::Rules,
        MayNameLayers::No,
    );
}

fn record_stylesheet_rule_conditions(engine_sheet: &NativeStyleSheet, document: NodeRef, gates_non_author_sheet: bool) {
    flush_deferred_style_change_event(document);
    let host = host_of(document);
    // Imported rules inherit the conditions of every enclosing import. Starting at an imported sheet would lose those
    // gates and could re-enable rules beneath a non-matching import.
    with_media_environment(document, MediaEnvironmentReaders::MediaRules, &mut |environment| {
        crate::css::style_sheet::publish_conditions(engine_sheet, host, environment, gates_non_author_sheet);
    });
}

fn record_stylesheet_conditions(
    engine_sheet: Option<&NativeStyleSheet>,
    sheet: &NativeStyleSheet,
    document_or_shadow_root: NodeRef,
    conditions_hold: bool,
) {
    let document = document_or_shadow_root.document();
    flush_deferred_style_change_event(document);
    let Some(engine_sheet) = engine_sheet else {
        return;
    };
    // An imported sheet gates only its own rules, not the entire enclosing engine sheet.
    if !std::ptr::eq(engine_sheet, sheet) {
        record_stylesheet_rule_conditions(engine_sheet, document, false);
        return;
    }
    let host = host_of(document);
    if sheet_id_for(host, engine_sheet) == 0 {
        return;
    }
    queue_style_change(
        host,
        StyleChange::SetSheetOccurrenceConditions {
            tree_scope: tree_scope_of(host, document_or_shadow_root),
            identity: sheet.occurrence_id(),
            conditions_hold,
        },
    );
}

/// Adds `owner`, a document or shadow root, to the owners of `sheet` and of the sheets it imports.
pub(super) fn add_owner(sheet: &NativeStyleSheet, owner: NodeRef) {
    // NB: Only a document that becomes an owner asks whether one was, so a sheet's thousandth shadow root does not
    //     walk the owners before it.
    let had_document_owner = owner.is_document() && sheet.has_document_owner();
    sheet.add_owner(owner);
    super::scope_sheets::note_possible_layers(owner, sheet);
    let document = owner.document();
    document.document_core().note_style_sheet_set_change();

    // CSSOM's "add a CSS style sheet" steps bail out once the disabled flag is set, so ownership alone should not
    // make a disabled sheet observable in the destination document. Delay its media-query evaluation and
    // CSS-connected font activation until the sheet actually becomes enabled.
    if !sheet.flag(NativeStyleSheetFlag::Disabled) {
        if sheet.engine.owners.len() == 1 {
            evaluate_media_queries(sheet, document);
        }
        let change = if owner.is_document() && !had_document_owner {
            FfiSheetFontsChange::OwnerAddedLoadingFonts
        } else {
            FfiSheetFontsChange::OwnersChanged
        };
        sheet_fonts(sheet, Some(document), change);
    }
    sheet.for_each_loaded_import(|imported| add_owner(imported, owner));
}

/// Removes `owner` from the owners of `sheet` and of the sheets it imports.
pub(super) fn remove_owner(sheet: &NativeStyleSheet, owner: NodeRef) {
    let is_removing_last_document_owner = owner.is_document()
        && sheet.position_of_owner(owner).is_some()
        && !(0..sheet.engine.owners.len()).any(|index| {
            let other = sheet.engine.owners.get(index);
            other != owner && other.is_document()
        });

    // CSS @font-face rules contribute to the document font source. Shadow-root-only sheets remain CSSOM-visible and
    // still style their tree, but match other browsers by not contributing shadow-scoped @font-face rules there.
    let document = owner.document();
    if !sheet.flag(NativeStyleSheetFlag::Disabled) {
        let change = if is_removing_last_document_owner {
            FfiSheetFontsChange::OwnerRemovedUnloadingFonts
        } else {
            FfiSheetFontsChange::OwnersChanged
        };
        sheet_fonts(sheet, Some(document), change);
    }
    sheet.remove_owner(owner);
    document.document_core().note_style_sheet_set_change();
    sheet.for_each_loaded_import(|imported| remove_owner(imported, owner));
}

/// # Safety
///
/// `owner` must be a live node, and the call made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_style_sheet_add_owner(sheet: &NativeStyleSheet, owner: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    add_owner(sheet, unsafe { node(owner) });
}

/// # Safety
///
/// As for [`rust_style_sheet_add_owner`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_style_sheet_remove_owner(sheet: &NativeStyleSheet, owner: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    remove_owner(sheet, unsafe { node(owner) });
}

/// The bytes the owners of `sheet` take on the heap.
#[unsafe(no_mangle)]
pub extern "C" fn rust_style_sheet_owners_external_memory_size(sheet: &NativeStyleSheet) -> usize {
    sheet.owners_heap_bytes()
}

/// Called once `sheet` has left the sheet list of `node`, a document or a shadow root.
pub(crate) fn record_stylesheet_detached(sheet: &NativeStyleSheet, node: NodeRef) {
    let document = node.document();
    flush_deferred_style_change_event(document);
    document.document_core().note_style_sheet_set_change();
    let host = host_of(document);
    let sheet_id = sheet_id_for(host, sheet);
    if sheet_id == 0 {
        return;
    }
    let tree_scope = tree_scope_of(host, node).0;
    let keeps_sharing = !sheet.engine.owners.is_empty();
    super::shared_sheets::detach_occurrences(Some(host), sheet, &[tree_scope], sheet.occurrence_id(), keeps_sharing);
    if sheet.shares_compiled_style_sheet() {
        if !keeps_sharing {
            sheet.set_shares_compiled_style_sheet(false);
            sheet.engine.engine_sheet_id.set(0);
        }
        return;
    }
    // A sheet of an element rarely comes back once it left its list, as the element makes a new one. One that does, as
    // where its element moves to another scope, is compiled again.
    // NB: An adopted sheet leaves the engine before the scope stops owning it.
    let has_other_owner = (0..sheet.engine.owners.len()).any(|index| sheet.engine.owners.get(index) != node);
    if !sheet.constructed() && !has_other_owner {
        sheet.engine.engine_sheet_id.set(0);
        release_sheet_rules(host, sheet_id);
    }
}

pub(super) fn record_stylesheet_conditions_in_scope(sheet: &NativeStyleSheet, node: NodeRef) {
    flush_deferred_style_change_event(node.document());
    record_stylesheet_conditions(sheet.compiled_sheet().as_deref(), sheet, node, sheet.conditions_hold());
}

// A sheet whose conditions stopped holding contributes nothing, so its declarations have to be taken back wherever they
// were winning, and given back when they hold again.
fn record_conditions_for_owners(sheet: &NativeStyleSheet) {
    if let Some(document) = sheet.owning_document() {
        flush_deferred_style_change_event(document);
    }
    let engine_sheet = sheet.compiled_sheet();
    let conditions_hold = sheet.conditions_hold();
    // SAFETY: Sheets are recorded on the main thread.
    crate::dom::rooted_nodes::with_rooted_nodes(&mut unsafe { main_thread() }, |_, owners| {
        for index in 0..sheet.engine.owners.len() {
            owners.push(sheet.engine.owners.get(index));
        }
        for index in 0..owners.len() {
            let owner = owners.get(index);
            if sheet.position_of_owner(owner).is_some() {
                record_stylesheet_conditions(engine_sheet.as_deref(), sheet, owner, conditions_hold);
            }
        }
    });
}

/// # Safety
///
/// As for [`rust_sheet_evaluate_media_queries`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_sheet_record_conditions_for_owners(sheet: &NativeStyleSheet) {
    record_conditions_for_owners(sheet);
}

/// Evaluates the media queries of `sheet` and of the sheets it imports in `document`, and answers how what they hold
/// changed.
pub(crate) fn evaluate_media_queries(sheet: &NativeStyleSheet, document: NodeRef) -> NativeStyleSheetMediaEvaluation {
    let sheet = &*sheet.retained();
    flush_deferred_style_change_event(document);
    let host = host_of(document);
    if sheet.match_without_media_queries(&host.sheet_inputs().media_states_token) {
        return NativeStyleSheetMediaEvaluation::default();
    }
    let mut result = NativeStyleSheetMediaEvaluation::default();
    let mut conditions = Vec::new();
    with_media_environment(document, MediaEnvironmentReaders::MediaRules, &mut |environment| {
        result = sheet.with_document_media_state(&host.sheet_inputs().media_states_token, |state| {
            sheet.evaluate_media_queries(environment.borrow(), state, &mut |identity, holds| {
                conditions.push((identity, holds));
            })
        });
    });
    crate::css::style_sheet::write_rule_conditions(host, conditions);
    if result.sheet_changed {
        record_conditions_for_owners(sheet);
    }
    if result.any_changed {
        sheet.engine.drop_rule_cache();
        if sheet.parent().is_some()
            && let Some(engine_sheet) = sheet.compiled_sheet()
        {
            record_stylesheet_rule_conditions(&engine_sheet, document, false);
        }
    }
    result
}

/// Has the font computer of a document, or of the document that owns a sheet where none, take in a change of the sheet.
pub type SheetFontsChangeHandler = fn(Option<&NativeStyleSheet>, Option<&NodeCell>, FfiSheetFontsChange);

static SHEET_FONTS_CHANGE_HANDLER: OnceLock<SheetFontsChangeHandler> = OnceLock::new();

/// Installs the handler, which the crate of the bindings has. A document's font computer installs it as it is created:
/// before the first one, there are no fonts that could change.
pub fn install_sheet_fonts_change_handler(handler: SheetFontsChangeHandler) {
    let _ = SHEET_FONTS_CHANGE_HANDLER.set(handler);
}

fn change_sheet_fonts(sheet: Option<&NativeStyleSheet>, document: Option<&NodeCell>, change: FfiSheetFontsChange) {
    if let Some(handler) = SHEET_FONTS_CHANGE_HANDLER.get() {
        handler(sheet, document, change);
    }
}

/// Has the fonts of `document`, or of the document of `sheet` where none, follow the change of the sheet.
#[unsafe(no_mangle)]
pub extern "C" fn rust_sheet_fonts_changed(
    sheet: Option<&NativeStyleSheet>,
    document: Option<&NodeCell>,
    change: FfiSheetFontsChange,
) {
    change_sheet_fonts(sheet, document, change);
}

pub(super) fn sheet_fonts(sheet: &NativeStyleSheet, document: Option<NodeRef>, change: FfiSheetFontsChange) {
    change_sheet_fonts(Some(sheet), document.as_ref().map(NodeRef::cell), change);
}

pub(super) fn sheet_fonts_of_document(document: NodeRef, change: FfiSheetFontsChange) {
    change_sheet_fonts(None, Some(document.cell()), change);
}

/// Has the owners of `sheet` take in what it now says, as its media or its rules changed.
pub(crate) fn invalidate_owners(sheet: &NativeStyleSheet) {
    let sheet = &*sheet.retained();
    let previously_matched = sheet.media_state();
    sheet.reset_media_state();
    sheet.engine.drop_rule_cache();
    // The media list may have changed, so its state is evaluated anew before the sheet reports what it now says.
    if let Some(document) = sheet.owning_document() {
        evaluate_media_queries(sheet, document);
        if previously_matched != NativeStyleSheetMediaState::Unevaluated && previously_matched != sheet.media_state() {
            sheet_fonts(sheet, None, FfiSheetFontsChange::MediaQueries);
            record_conditions_for_owners(sheet);
        }
    }
    super::scope_sheets::invalidate_rule_caches_of_owners(sheet);
}

/// Sets the disabled flag of `sheet`.
pub fn set_disabled(_: impl OnMainThread, sheet: &NativeStyleSheet, disabled: bool) {
    if sheet.flag(NativeStyleSheetFlag::Disabled) == disabled {
        return;
    }
    let document = sheet.owning_document();
    // A disabled sheet stops evaluating its media queries, so what they last held goes stale either way.
    sheet.reset_media_state();
    sheet.set_flag(NativeStyleSheetFlag::Disabled, disabled);
    if !disabled && let Some(document) = document {
        evaluate_media_queries(sheet, document);
    }
    record_conditions_for_owners(sheet);
    let change = if disabled {
        FfiSheetFontsChange::Disabled
    } else {
        FfiSheetFontsChange::Enabled
    };
    sheet_fonts(sheet, document, change);
    invalidate_owners(sheet);
}

/// Evaluates the media queries of `sheet` in `document`, and has `result` say how what they hold changed.
///
/// # Safety
///
/// The node must be live, and the sheet a live sheet of a live state, on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_sheet_evaluate_media_queries(
    sheet: &NativeStyleSheet,
    document: &NodeCell,
    result: &mut NativeStyleSheetMediaEvaluation,
) {
    // SAFETY: Guaranteed by the caller.
    *result = evaluate_media_queries(sheet, unsafe { node(document) });
}

/// # Safety
///
/// As for [`rust_sheet_evaluate_media_queries`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_sheet_invalidate_owners(sheet: &NativeStyleSheet) {
    invalidate_owners(sheet);
}

/// # Safety
///
/// As for [`rust_sheet_evaluate_media_queries`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_sheet_set_disabled(sheet: &NativeStyleSheet, disabled: bool) {
    // SAFETY: Guaranteed by the caller.
    set_disabled(
        unsafe { crate::dom::bindings::OnMainThreadByContract::new() },
        sheet,
        disabled,
    );
}

/// Publishes the conditions the rules of `sheet`, a user agent or user sheet, are gated by in `document`.
///
/// # Safety
///
/// As for [`rust_sheet_evaluate_media_queries`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_sheet_record_rule_conditions(sheet: &NativeStyleSheet, document: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    record_stylesheet_rule_conditions(sheet, unsafe { node(document) }, true);
}

// A rule arrived in `sheet`: `rule`, or the rules of the sheet the import rule `identity` names loaded. Compile it, and
// everything it brings with it, into the position it holds.
fn record_rule_inserted(sheet: &NativeStyleSheet, rule: Option<&NativeRule>, identity: u64) {
    let Some(sheet) = sheet.compiled_sheet() else {
        return;
    };
    let sheet = &*sheet;
    let (identity, changes_environment, may_name_layers) = match rule {
        Some(rule) => (
            RuleRef::Materialized(rule).identity(),
            RuleRef::Materialized(rule).change_needs_style_environment_bump(),
            if crate::css::rule::is_style_rule_without_child_rules(rule) {
                MayNameLayers::No
            } else {
                MayNameLayers::Yes
            },
        ),
        None => (identity, true, MayNameLayers::Yes),
    };
    for_each_engine_copy(sheet, |host, document, sheet_id| {
        if changes_environment {
            document.document_core().bump_style_environment_version();
        }
        compile_rules_into(
            host,
            document,
            sheet_id,
            sheet,
            identity,
            NativeCompilationPurpose::Rules,
            may_name_layers,
        );
    });
}

// A rule left `sheet_it_left`, which detached `detached_import` as it did. Retire the identities it compiled into, so
// nothing it decided keeps deciding.
fn record_rule_removed(
    sheet_it_left: &NativeStyleSheet,
    rule: &NativeRule,
    detached_import: Option<&NativeStyleSheet>,
) {
    let compiled_sheet = sheet_it_left.compiled_sheet();
    // SAFETY: Sheets are recorded on the main thread.
    let mut main_thread = unsafe { main_thread() };
    if stop_sharing_compiled_style_sheet(&mut main_thread, sheet_it_left) {
        return;
    }
    for_each_document_with_engine_copy(sheet_it_left, |document| {
        flush_deferred_style_change_event(document);
        let host = host_of(document);
        let sheet_id = compiled_sheet
            .as_ref()
            .map_or(0, |compiled_sheet| sheet_id_for(host, compiled_sheet));
        super::bridge::remove_native_rule(
            host,
            sheet_it_left,
            rule,
            detached_import,
            sheet_id,
            |changes_environment, has_counter_style| {
                if changes_environment {
                    document.document_core().bump_style_environment_version();
                }
                if has_counter_style {
                    invalidate_counter_style_caches(sheet_it_left, Some(document));
                }
            },
            |declares_layer| {
                if declares_layer {
                    publish_layer_order_for_sheet(sheet_it_left, document);
                }
            },
        );
    });
}

/// `rule`, a style rule of `sheet`, kept its place and its declarations, and changed what it selects.
pub fn style_rule_selector_changed(_: impl OnMainThread, sheet: &NativeStyleSheet, rule: &NativeRule) {
    let sheet = &*sheet.retained();
    record_rule_selector_changed(sheet, rule);
    invalidate_owners(sheet);
}

fn record_rule_selector_changed(sheet: &NativeStyleSheet, rule: &NativeRule) {
    let Some(sheet) = sheet.compiled_sheet() else {
        return;
    };
    let sheet = &*sheet;
    let identity = RuleRef::Materialized(rule).identity();
    for_each_engine_copy(sheet, |host, document, sheet_id| {
        compile_rules_into(
            host,
            document,
            sheet_id,
            sheet,
            identity,
            NativeCompilationPurpose::Selectors,
            MayNameLayers::Yes,
        );
    });
}

// A rule of `sheet` kept its place and its selector, and changed what it declares.
fn record_rule_declarations_changed(sheet: &NativeStyleSheet, rule: &NativeRule) {
    // SAFETY: Sheets are recorded on the main thread.
    let mut main_thread = unsafe { main_thread() };
    let Some(sheet) = sheet.compiled_sheet() else {
        return;
    };
    let sheet = &*sheet;
    if stop_sharing_compiled_style_sheet(&mut main_thread, sheet) {
        return;
    }
    for_each_document_with_engine_copy(sheet, |document| {
        flush_deferred_style_change_event(document);
        let rule_ref = RuleRef::Materialized(rule);
        let changes_environment =
            rule_ref.rule_type() != NativeRuleType::Keyframe && rule_ref.change_needs_style_environment_bump();
        let host = host_of(document);
        let declares_transitions =
            super::bridge::native_rule_declarations_changed(host, sheet_id_for(host, sheet), rule, || {
                if changes_environment {
                    document.document_core().bump_style_environment_version();
                }
            });
        if declares_transitions {
            note_css_transitions_may_observe_style_changes(document);
        }
    });
}

/// # Safety
///
/// As for [`rust_sheet_evaluate_media_queries`], and the rule and the import must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_sheet_record_rule_inserted(
    sheet: &NativeStyleSheet,
    rule: Option<&NativeRule>,
    identity: u64,
) {
    record_rule_inserted(sheet, rule, identity);
}

/// `rule` left the rules of `sheet`, which detached `detached_import` as it did.
pub fn rule_removed(
    _: impl OnMainThread,
    sheet: &NativeStyleSheet,
    rule: &NativeRule,
    detached_import: Option<&NativeStyleSheet>,
) {
    let sheet = &*sheet.retained();
    record_rule_removed(sheet, rule, detached_import);
    invalidate_owners(sheet);
    sheet_fonts(sheet, None, FfiSheetFontsChange::Rules);
}

/// What `rule`, a rule of `sheet`, declares changed.
pub fn rule_declarations_changed(_: impl OnMainThread, sheet: &NativeStyleSheet, rule: &NativeRule) {
    let sheet = &*sheet.retained();
    record_rule_declarations_changed(sheet, rule);
    // What a style rule's declarations say is published for the rule itself, so the scope's rule cache is still good:
    // the rules it holds have not moved. Any other rule kind can change what the cascade builds from, and the sheet has
    // to say so.
    let rule_type = RuleRef::Materialized(rule).rule_type();
    if matches!(rule_type, NativeRuleType::Style | NativeRuleType::NestedDeclarations) {
        return;
    }
    invalidate_owners(sheet);
    if rule_type == NativeRuleType::FontFace {
        sheet_fonts(sheet, None, FfiSheetFontsChange::Rules);
    }
    // NB: The position options of boxes are made from the @position-try rules a scope publishes as it builds its rule
    //     cache, and a change to a rule's declarations leaves no other style work that would build it.
    if rule_type == NativeRuleType::PositionTry {
        let mut index = 0;
        while index < sheet.engine.owners.len() {
            super::scope_sheets::build_rule_cache_if_needed(sheet.engine.owners.get(index));
            index += 1;
        }
    }
}

/// The rules of `sheet` were replaced, by `replace()` or `replaceSync()`.
pub fn rules_replaced(_: impl OnMainThread, sheet: &NativeStyleSheet) {
    let sheet = &*sheet.retained();
    record_rules_replaced(sheet);
    invalidate_owners(sheet);
    sheet_fonts(sheet, None, FfiSheetFontsChange::Rules);
}

/// The media list of `sheet`, or of one of its rules when `rule_media` says so, changed.
pub fn media_changed(_: impl OnMainThread, sheet: &NativeStyleSheet, rule_media: bool) {
    let sheet = &*sheet.retained();
    if rule_media {
        // SAFETY: The bindings run on the main thread.
        stop_sharing_compiled_style_sheet(&mut unsafe { main_thread() }, sheet);
    }
    invalidate_owners(sheet);
    sheet_fonts(sheet, None, FfiSheetFontsChange::Rules);
    // Which of the sheet's rules are gated is published from here rather than from the transition
    // `evaluate_media_queries` reports, because a list that has just been reparsed has evaluated nothing: a freshly
    // parsed query reads as not matching, so turning a condition off looks like no change at all. Saying the state
    // outright leaves it to the engine to reject what did not move, which it does.
    if let Some(engine_sheet) = sheet.compiled_sheet() {
        for_each_document_with_engine_copy(&engine_sheet, |document| {
            record_stylesheet_rule_conditions(&engine_sheet, document, false);
        });
    }
}

/// # Safety
///
/// As for [`rust_sheet_record_rule_inserted`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_sheet_media_changed(sheet: &NativeStyleSheet) {
    // SAFETY: Guaranteed by the caller.
    media_changed(
        unsafe { crate::dom::bindings::OnMainThreadByContract::new() },
        sheet,
        false,
    );
}

/// Drops what the sheet collected of its rules, and has C++ collect its imports anew where it collected some before,
/// or the rules of the sheet, or `inserted`, hold an import rule.
fn recalculate_rule_caches(sheet: &NativeStyleSheet, inserted: Option<&NativeRule>) {
    sheet.engine.drop_rule_cache();
    let is_import = |rule_type| rule_type == NativeRuleType::Import;
    if sheet.engine.flag(super::sheet_owners::SHEET_ENGINE_HAS_IMPORTS)
        || inserted.is_some_and(|rule| is_import(RuleRef::Materialized(rule).rule_type()))
        || sheet
            .rules()
            .visit_rules(&mut |rule| {
                if is_import(rule.rule_type()) {
                    std::ops::ControlFlow::Break(())
                } else {
                    std::ops::ControlFlow::Continue(())
                }
            })
            .is_break()
    {
        // SAFETY: The state of a sheet that changes is live.
        unsafe { web_css_sheet_recalculate_rule_caches(sheet.companion()) };
    }
}

/// The rules of `sheet` changed through its rule list.
pub fn rules_changed(_: impl OnMainThread, sheet: &NativeStyleSheet) {
    recalculate_rule_caches(sheet, None);
}

/// Whether `rule` is a `@media` rule, or holds one at any depth.
fn holds_media_rule(rule: RuleRef<'_>) -> bool {
    rule.rule_type() == NativeRuleType::Media
        || rule
            .visit_children(&mut |child| {
                if holds_media_rule(child) {
                    std::ops::ControlFlow::Break(())
                } else {
                    std::ops::ControlFlow::Continue(())
                }
            })
            .is_break()
}

/// `rule` arrived in the rules of `sheet`.
pub fn rule_inserted(_: impl OnMainThread, sheet: &NativeStyleSheet, rule: &NativeRule) {
    let sheet = &*sheet.retained();
    recalculate_rule_caches(sheet, Some(rule));
    record_rule_inserted(sheet, Some(rule), 0);
    // OPTIMIZATION: A style rule or a keyframes rule arriving in a style element's own sheet changes only which rules
    //               the scope holds, so dropping the rule cache is enough. Anything else can change what the sheet as
    //               a whole contributes, which is what invalidate_owners() reads anew.
    // NB: The media queries of a `@media` rule nested in the style rule are evaluated now, as the sheet's are: a later
    //     evaluation tells what changed by what they evaluated to before it.
    // OPTIMIZATION: A style rule that holds no rule defines nothing the rule cache of a scope collects, so the cache
    //               stands. A page that makes its style rules as it runs inserts one such rule after another.
    let style_element_sheet = !sheet.constructed()
        && sheet.engine.owner_node().is_some_and(|node| {
            node.class_id()
                .is_a(crate::dom::node_class::NodeClassId::HTMLStyleElement)
        });
    if !style_element_sheet
        || !matches!(
            RuleRef::Materialized(rule).rule_type(),
            NativeRuleType::Keyframes | NativeRuleType::Style
        )
        || holds_media_rule(RuleRef::Materialized(rule))
    {
        invalidate_owners(sheet);
    } else if !crate::css::rule::is_style_rule_without_child_rules(rule) {
        super::scope_sheets::invalidate_rule_caches_of_owners(sheet);
    }
    sheet_fonts(sheet, None, FfiSheetFontsChange::Rules);
}

/// # Safety
///
/// As for [`rust_sheet_record_rule_inserted`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_sheet_rule_inserted(sheet: &NativeStyleSheet, rule: &NativeRule) {
    // SAFETY: Guaranteed by the caller.
    rule_inserted(
        unsafe { crate::dom::bindings::OnMainThreadByContract::new() },
        sheet,
        rule,
    );
}

/// `inserted` arrived in, or `removed` left, the child rules of `parent`, a rule of `sheet`.
pub fn nested_rules_changed(
    _: impl OnMainThread,
    sheet: &NativeStyleSheet,
    parent: &NativeRule,
    inserted: Option<&NativeRule>,
    removed: Option<&NativeRule>,
) {
    let sheet = &*sheet.retained();
    let function = crate::css::rule::containing_function(parent);
    // SAFETY: A rule that contains a rule is live while it does.
    if let Some(function) = unsafe { function.as_ref() } {
        record_rule_declarations_changed(sheet, function);
    } else if let Some(inserted) = inserted {
        record_rule_inserted(sheet, Some(inserted), 0);
    } else if let Some(removed) = removed {
        record_rule_removed(sheet, removed, None);
    }
    invalidate_owners(sheet);
    sheet_fonts(sheet, None, FfiSheetFontsChange::Rules);
}

/// The keyframes of `rule`, a keyframes rule of `sheet`, changed.
pub fn keyframes_rule_changed(_: impl OnMainThread, sheet: &NativeStyleSheet, rule: &NativeRule) {
    record_rule_declarations_changed(sheet, rule);
    invalidate_owners(sheet);
}

/// `rule`, a keyframes rule of `sheet`, is about to change its name, after which [`keyframes_rule_renamed`] follows.
pub fn keyframes_rule_will_rename(_: impl OnMainThread, sheet: &NativeStyleSheet, rule: &NativeRule) {
    if let Some(sheet) = sheet.compiled_sheet() {
        record_rule_removed(&sheet, rule, None);
    }
}

pub fn keyframes_rule_renamed(_: impl OnMainThread, sheet: &NativeStyleSheet, rule: &NativeRule) {
    record_rule_inserted(sheet, Some(rule), 0);
    invalidate_owners(sheet);
}

/// A descriptor of `rule`, a counter style rule of `sheet`, changed.
pub fn counter_style_rule_changed(_: impl OnMainThread, sheet: &NativeStyleSheet, rule: &NativeRule) {
    invalidate_counter_style_caches(sheet, None);
    record_rule_declarations_changed(sheet, rule);
}

pub(super) fn record_rules_replaced(sheet: &NativeStyleSheet) {
    for_each_engine_copy(sheet, |host, document, sheet_id| {
        super::rule_writes::begin_sheet_rules_replacement(host, sheet_id);
        compile_rules_into(
            host,
            document,
            sheet_id,
            sheet,
            0,
            NativeCompilationPurpose::Rules,
            MayNameLayers::Yes,
        );
        let declaration_block = host.next_declaration_block_version();
        if let Some(sheet) = sheet_number(sheet_id) {
            queue_style_change(
                host,
                StyleChange::FinishSheetRulesReplacement {
                    sheet,
                    declaration_block,
                },
            );
        }
    });
}

/// Settles a style-change boundary deferred by a geometry read in each document whose engine holds a copy of the rules of
/// `sheet`, before a rule of it changes its declaration block.
pub fn flush_deferred_style_change_events(_: impl OnMainThread, sheet: &NativeStyleSheet) {
    if let Some(sheet) = sheet.compiled_sheet() {
        flush_deferred_style_change_events_for_sheet(&sheet);
    }
}

// The user-agent and user origins have no style sheet list to attach from, so nothing announces them the way an author
// sheet announces itself. They still carry the rules a great deal of state invalidation depends on: `:focus-visible`
// outlines come from the user-agent sheet, and a content blocker's `span:hover` comes from the user one. An engine that
// owns state invalidation without knowing those rules silently stops invalidating for them.
//
// The user-agent sheets are shared between documents, so their StyleEngine identities cannot live on the sheet the way
// an author sheet's does; the engine holds them, per document, alongside the sheets they name. The user sheet is rebuilt
// rather than edited when content blockers change, so the set is compared by identity.
/// Records `sheets`, the user-agent and user sheets of `document` with their cascade origins `origins`, collected under
/// `key` in cascade order. `prepare` flushes what the document defers and answers the sheet number of its first author
/// sheet, or 0.
///
/// # Safety
///
/// The document and the sheets must be live, `prepare` safe to call with `context`, on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_sheet_record_non_author_sheets(
    document: &NodeCell,
    key: &FfiNonAuthorSheetsKey,
    sheets: ak::Span<'_, *const NativeStyleSheet>,
    origins: ak::Span<'_, FfiCascadeOrigin>,
    context: *mut c_void,
    prepare: FfiPrepareNonAuthorSheets,
) {
    // SAFETY: Guaranteed by the caller.
    let document = unsafe { node(document) };
    let host = host_of(document);
    publish_document_kind(host, document);
    // SAFETY: Guaranteed by the caller.
    let sheets: Vec<&NativeStyleSheet> = sheets.as_slice().iter().map(|&sheet| unsafe { &*sheet }).collect();
    let origins = origins.as_slice();
    let identities: Vec<u64> = sheets.iter().map(|sheet| sheet.identity()).collect();
    let recorded = host.non_author_sheets();
    if recorded.content_blocker_sheet() != key.content_blocker_sheet {
        let mut lists = Vec::new();
        if let Some(sheet) = sheets
            .iter()
            .find(|sheet| sheet.identity() == key.content_blocker_sheet)
        {
            let _ = sheet.rules().visit_rules(&mut |rule| {
                if let Some(list) = rule.selectors()
                    && list.selectors.iter().any(|selector| {
                        selector.arena_has_text_selectors() && super::text_selectors::uses_text(selector)
                    })
                {
                    lists.push(list.selectors);
                }
                std::ops::ControlFlow::Continue(())
            });
        }
        if recorded.has_text_selectors.replace(!lists.is_empty()) || !lists.is_empty() {
            host.write_rules(super::rule_writes::RuleWrite::TextSelectors(lists));
        }
    }
    // These origins cascade before every author sheet, so each is inserted ahead of the first one rather than appended.
    // Inserting each new sheet before that same successor keeps them in the order they were collected.
    let mut attach = |index: usize, successor: u32| -> u32 {
        let sheet = sheets[index];
        // A user agent sheet's rules are the process's: the first document needing the sheet has them compiled, and
        // each document only notes what its media leave out of them.
        if origins[index] == FfiCascadeOrigin::UserAgent {
            publish_user_agent_sheet(sheet, document);
            let mut sheet_id = 0;
            with_media_environment(document, MediaEnvironmentReaders::MediaRules, &mut |environment| {
                sheet_id = crate::css::style_sheet::user_agent_style_sheet_attach(sheet, host, successor, environment);
            });
            register_sheet_source(host, sheet);
            return sheet_id;
        }
        let sheet_id = super::rule_writes::add_sheet(host, origins[index]);
        attach_sheet(host, sheet_id, TreeScopeID::DOCUMENT, successor);
        compile_rules_into(
            host,
            document,
            sheet_id,
            sheet,
            0,
            NativeCompilationPurpose::Rules,
            MayNameLayers::Yes,
        );
        sheet_id
    };
    // SAFETY: Guaranteed by the caller.
    unsafe {
        super::non_author_sheets::record_non_author_sheets(host, key, &identities, context, prepare, &mut attach);
    };
    if origins.contains(&FfiCascadeOrigin::User) {
        super::scope_sheets::publish_cascade_layer_order(document, None);
    }
}

/// The sheet the engine of `host` names `identity` as the source of rules of.
pub(super) fn sheet_source(host: &DocumentHost, identity: u64) -> Option<Rc<NativeStyleSheet>> {
    host.sheet_inputs()
        .sources
        .borrow()
        .get(&identity)
        .and_then(Weak::upgrade)
}

#[cfg(test)]
mod ffi_test_stubs {
    use super::*;

    #[unsafe(no_mangle)]
    extern "C" fn web_css_flush_deferred_style_change_event(_: &NodeCell) {}
    #[unsafe(no_mangle)]
    extern "C" fn web_css_flush_style_engine(_: &NodeCell) {}
    #[unsafe(no_mangle)]
    extern "C" fn web_css_style_engine_host(_: &NodeCell) -> *const c_void {
        std::ptr::null()
    }
    #[unsafe(no_mangle)]
    extern "C" fn web_css_lend_media_environment(
        _: &NodeCell,
        _: MediaEnvironmentReaders,
        _: *mut c_void,
        _: unsafe extern "C" fn(*mut c_void, FfiMediaEnvironment<'_>),
    ) {
    }
    #[unsafe(no_mangle)]
    extern "C" fn web_css_take_in_pending_style_arrivals(_: &NodeCell) {}
    #[unsafe(no_mangle)]
    extern "C" fn web_css_note_matching_dark_color_scheme_query(_: &NodeCell) {}
    #[unsafe(no_mangle)]
    extern "C" fn web_css_streams_rule_writes(_: &NodeCell) -> bool {
        false
    }
    #[unsafe(no_mangle)]
    extern "C" fn web_css_sheet_lend_base_url(
        _: *const c_void,
        _: Option<&NodeCell>,
        _: *mut c_void,
        _: unsafe extern "C" fn(*mut c_void, ak::Span<'_, u8>),
    ) {
    }
    #[unsafe(no_mangle)]
    extern "C" fn web_css_sheet_recalculate_rule_caches(_: *const c_void) {}
    #[unsafe(no_mangle)]
    extern "C" fn web_css_sheet_state_ref(_: *const c_void) {}
    #[unsafe(no_mangle)]
    extern "C" fn web_css_sheet_state_unref(_: *const c_void) {}
    #[unsafe(no_mangle)]
    extern "C" fn web_css_sheet_state_visit_edges(_: *const c_void, _: *mut c_void) {}
    #[unsafe(no_mangle)]
    extern "C" fn web_css_document_non_author_sheets(
        _: &NodeCell,
        _: super::super::scope_sheets::FfiNonAuthorSheets,
        _: *mut c_void,
        _: unsafe extern "C" fn(*mut c_void, &NativeStyleSheet),
    ) {
    }
    #[unsafe(no_mangle)]
    extern "C" fn web_css_layout_node_arena_host(_: &NodeCell, _: bool) -> *const c_void {
        std::ptr::null()
    }
}
