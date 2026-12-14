/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a document's style engine hears of its style sheets: a sheet attaching to a tree scope and leaving it, its rules
//! compiling into the sheet's program, and its rules changing in every engine that holds a copy of them.

use super::boundary::StyleChange;
use super::bridge::FfiCascadeOrigin;
use super::index::StyleAtomID;
use super::non_author_sheets::{FfiNonAuthorSheetsKey, FfiPrepareNonAuthorSheets};
use super::pipeline::rule_store::SheetID;
use super::sheet_owners::SHEET_ENGINE_COMPILED_STYLE_SHEET_IS_UNSHAREABLE;
use super::tree::TreeScopeID;
use crate::css::parser::query_parser::FfiMediaEnvironment;
use crate::css::rule::compilation::{
    NativeCompilationCallbacks, NativeCompilationContext, NativeCompilationPurpose, NativeCompilationResult,
    NativeStylePublication, style_sheet_compile, user_agent_style_sheet_publish,
};
use crate::css::rule::read::RuleRef;
use crate::css::rule::{NativeRule, NativeRuleType};
use crate::css::style_sheet::NativeStyleSheet;
use crate::dom::node::NodeCell;
use crate::dom::node_core::DOCUMENT_IS_HTML_DOCUMENT;
use crate::dom::node_ref::NodeRef;
use crate::fast_hash::{FastMap, FastSet};
use crate::render_state::{ArenaChange, DocumentHost};
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::rc::{Rc, Weak};

crate::stage::main_thread_ffi_entries!(without_host);

unsafe extern "C" {
    fn web_css_flush_deferred_style_change_event(document: &NodeCell);
    /// The Layout::RustFFI::DocumentHost of the style engine of `document`.
    fn web_css_style_engine_host(document: &NodeCell) -> *const c_void;
    /// Lends the media environment of `document` to `call`, which it makes with `context`.
    fn web_css_lend_media_environment(
        document: &NodeCell,
        context: *mut c_void,
        call: unsafe extern "C" fn(*mut c_void, FfiMediaEnvironment<'_>),
    );
    /// Takes in the subtrees that wait to arrive in `document`, under a read of its render state.
    fn web_css_take_in_pending_style_arrivals(document: &NodeCell);
    fn web_css_note_css_transitions_may_observe_style_changes(document: &NodeCell);
    /// Whether the render owner takes the rules of a sheet in beside the host as `document` parses: until its first
    /// style update, while it has a navigable.
    fn web_css_streams_rule_writes(document: &NodeCell) -> bool;
    /// Lends the base URL the shared program of the sheet whose state is `companion` compiles with in `document`, as
    /// UTF-8, to `call`, which it makes with `context`.
    fn web_css_sheet_lend_share_base_url(
        companion: *const c_void,
        document: &NodeCell,
        context: *mut c_void,
        call: unsafe extern "C" fn(*mut c_void, ak::Span<'_, u8>),
    );
    fn web_css_sheet_evaluate_media_queries(companion: *const c_void, document: &NodeCell);
    fn web_css_sheet_state_ref(companion: *const c_void);
    fn web_css_sheet_state_unref(companion: *const c_void);
    fn web_css_sheet_state_visit_edges(companion: *const c_void, visitor: *mut c_void);
    /// Has the style scope of `scope`, a document or shadow root, publish its cascade layer order, counting the sheet
    /// whose state is `pending_attachment`, if not null, as attached.
    fn web_css_scope_publish_cascade_layer_order(scope: &NodeCell, pending_attachment: *const c_void);
    /// The native sheet that follows the sheet whose state is `companion` in the cascade order of the style scope of
    /// `scope`, or null.
    fn web_css_scope_following_sheet(scope: &NodeCell, companion: *const c_void) -> *const c_void;
    fn web_css_scope_invalidate_counter_style_cache(scope: &NodeCell);
}

/// What the host keeps of the sheets of its document beside their own state.
#[derive(Default)]
pub(crate) struct SheetInputs {
    /// The sheets whose rules the engine names as their source, by their native identity, for DevTools.
    sources: RefCell<FastMap<u64, Weak<NativeStyleSheet>>>,
    /// How many sources there may be before those of dead sheets are dropped.
    sources_to_prune_at: Cell<usize>,
    /// The sheet number of each constructed sheet attached in the document, by its native identity. A constructed
    /// sheet compiles once in each document that adopts it, so the number is the document's. The document keeps each
    /// such sheet, and its state, alive.
    constructed: RefCell<FastMap<u64, (Rc<NativeStyleSheet>, u32)>>,
    /// The atom of the HTML namespace if the document is an HTML document, or 0, as the engine last heard it.
    html_element_namespace: Cell<u32>,
}

impl Drop for SheetInputs {
    fn drop(&mut self) {
        for (_, (sheet, _)) in self.constructed.take() {
            let companion = sheet.companion();
            if !companion.is_null() {
                // SAFETY: The document held a reference to the state, which lives while it does.
                unsafe { web_css_sheet_state_unref(companion) };
            }
        }
    }
}

/// The host of the style engine of `document`, which the document makes where it has none yet. The core of a document
/// names the host only once the engine tracks its tree.
fn host_of(document: NodeRef) -> &'static DocumentHost {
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
/// `sheet` must point to a live native sheet that an `Rc` owns.
unsafe fn retain(sheet: &NativeStyleSheet) -> Rc<NativeStyleSheet> {
    // SAFETY: Guaranteed by the caller.
    unsafe { NativeStyleSheet::retained_from_raw(std::ptr::from_ref(sheet)) }
}

fn flush_deferred_style_change_event(document: NodeRef) {
    if document.document_core().may_have_deferred_style_change_event() {
        // SAFETY: The document is live.
        unsafe { web_css_flush_deferred_style_change_event(document.cell()) };
    }
}

fn with_media_environment(document: NodeRef, visit: &mut dyn FnMut(FfiMediaEnvironment<'_>)) {
    unsafe extern "C" fn call(visit: *mut c_void, environment: FfiMediaEnvironment<'_>) {
        // SAFETY: The context is the visit below, for the duration of the call.
        let visit = unsafe { &mut *visit.cast::<&mut dyn FnMut(FfiMediaEnvironment<'_>)>() };
        visit(environment);
    }
    let mut visit = visit;
    // SAFETY: The document is live, and the visit outlives the call.
    unsafe {
        web_css_lend_media_environment(document.cell(), (&raw mut visit).cast(), call);
    }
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

fn tree_scope_of(host: &DocumentHost, document_or_shadow_root: NodeRef) -> TreeScopeID {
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
    // SAFETY: A sheet the host attaches is one an Rc owns.
    let retained = unsafe { retain(sheet) };
    let previous = host
        .sheet_inputs()
        .constructed
        .borrow_mut()
        .insert(sheet.identity(), (retained, sheet_id));
    if previous.is_none() {
        // SAFETY: The state of a sheet that attaches is live.
        unsafe { web_css_sheet_state_ref(sheet.companion()) };
    }
}

fn register_sheet_source(host: &DocumentHost, sheet: &NativeStyleSheet) {
    // SAFETY: A sheet whose rules the host publishes is one an Rc owns.
    let retained = unsafe { retain(sheet) };
    let inputs = host.sheet_inputs();
    let mut sources = inputs.sources.borrow_mut();
    if !sources.contains_key(&sheet.identity()) && sources.len() >= inputs.sources_to_prune_at.get() {
        sources.retain(|_, sheet| sheet.strong_count() != 0);
        inputs.sources_to_prune_at.set((sources.len() * 2).max(8));
    }
    sources.insert(sheet.identity(), Rc::downgrade(&retained));
}

// https://html.spec.whatwg.org/multipage/semantics-other.html#case-sensitivity-of-selectors
// A handful of attribute names compare their values ASCII case-insensitively, but only on an HTML element in an HTML
// document. The element half is the namespace each element already publishes; this is the document half, and a selector
// is compiled against it, so it has to be said before any rule is.
fn publish_document_kind(host: &DocumentHost, document: NodeRef) {
    let namespace_atom = if document.document_core().flags() & DOCUMENT_IS_HTML_DOCUMENT != 0 {
        // SAFETY: The namespace is a live fly string.
        unsafe { super::host_atoms::intern(host, crate::namespace::HTML.raw_identity()) }.0
    } else {
        0
    };
    // NB: The engine keeps the atom it was told alive, so an equal one names the same namespace.
    if host.sheet_inputs().html_element_namespace.replace(namespace_atom) != namespace_atom {
        queue_style_change(
            host,
            StyleChange::SetHtmlElementNamespace {
                namespace_atom: StyleAtomID(namespace_atom),
            },
        );
    }
}

// https://drafts.csswg.org/css-cascade-6/#scope-atrule
// An `@scope` with no `<scope-start>` roots at an element rather than at a selector, so nothing the compiler reads says
// where it is. Resolving it here is the same walk the matcher makes, and the engine names the answer by identity.
const IMPLICIT_SCOPE_ROOT_OF_THE_CONTAINING_TREE: u32 = 0xffff_ffff;

unsafe extern "C" fn implicit_scope_root(source: *const c_void) -> u32 {
    // SAFETY: Every source of a compilation is a live native sheet.
    let sheet = unsafe { &*source.cast::<NativeStyleSheet>() };
    // If no <scope-start> is specified, the scoping root is the parent element of the owner node of the stylesheet
    // where the @scope rule is defined.
    if let Some(parent) = sheet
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

unsafe extern "C" fn import_source(_: *const c_void, _: u64, imported: &NativeStyleSheet) -> *const c_void {
    std::ptr::from_ref(imported).cast()
}

/// What a compilation does with each rule it compiled: `source` is the native sheet the rule is of.
type CompilationVisitor<'a> = dyn FnMut(NativeRuleType, &NativeStyleSheet, NativeCompilationResult) + 'a;

unsafe extern "C" fn visit_rule(
    context: *const c_void,
    source: *const c_void,
    _: u64,
    rule_type: NativeRuleType,
    _: &NativeCompilationContext,
    result: NativeCompilationResult,
) -> bool {
    // SAFETY: The context is the visitor of the compilation, for its duration.
    let visit = unsafe { &mut *context.cast::<&mut CompilationVisitor<'_>>().cast_mut() };
    // SAFETY: Every source of a compilation is a live native sheet.
    visit(rule_type, unsafe { &*source.cast::<NativeStyleSheet>() }, result);
    true
}

fn visit_compilation(
    host: &DocumentHost,
    document: NodeRef,
    sheet: &NativeStyleSheet,
    rule_identity: u64,
    purpose: NativeCompilationPurpose,
    sheet_id: u32,
    visit: &mut CompilationVisitor<'_>,
) {
    // An implicit scope is named by its root's identity, which a root still waiting to arrive takes first.
    if crate::css::rule::read::rule_list_has_implicit_scope(sheet.rules()) {
        // SAFETY: The document is live.
        unsafe { web_css_take_in_pending_style_arrivals(document.cell()) };
    }
    let mut visit = visit;
    let callbacks = NativeCompilationCallbacks {
        context: (&raw mut visit).cast_const().cast(),
        import_source,
        implicit_scope_root,
        visit_rule,
    };
    let publication = NativeStylePublication { host, sheet: sheet_id };
    with_media_environment(document, &mut |environment| {
        // SAFETY: The callbacks and the publication are valid for the call, and the sheet is its own source.
        unsafe {
            style_sheet_compile(
                sheet,
                rule_identity,
                purpose,
                std::ptr::from_ref(sheet).cast(),
                environment,
                &callbacks,
                &publication,
            );
        }
    });
}

/// Has the style scope of each owner of `sheet` in `document` publish its cascade layer order.
fn publish_layer_order_for_sheet(sheet: &NativeStyleSheet, document: NodeRef) {
    let mut index = 0;
    while index < sheet.engine.owner_count() {
        let owner = sheet.engine.owner(index);
        if owner.document() == document {
            // SAFETY: The owner is live.
            unsafe { web_css_scope_publish_cascade_layer_order(owner.cell(), std::ptr::null()) };
        }
        index += 1;
    }
}

fn invalidate_counter_style_caches(sheet: &NativeStyleSheet, document: Option<NodeRef>) {
    let mut index = 0;
    while index < sheet.engine.owner_count() {
        let owner = sheet.engine.owner(index);
        if document.is_none_or(|document| owner.document() == document) {
            // SAFETY: The owner is live.
            unsafe { web_css_scope_invalidate_counter_style_cache(owner.cell()) };
        }
        index += 1;
    }
}

fn note_css_transitions_may_observe_style_changes(document: NodeRef) {
    // SAFETY: The document is live.
    unsafe { web_css_note_css_transitions_may_observe_style_changes(document.cell()) };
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
    let mut visit = |rule_type: NativeRuleType, source: &NativeStyleSheet, result: NativeCompilationResult| {
        if purpose == NativeCompilationPurpose::Selectors && result.published {
            document.document_core().bump_style_environment_version();
        }
        if result.declares_transitions {
            note_css_transitions_may_observe_style_changes(document);
        }
        if rule_type == NativeRuleType::CounterStyle {
            invalidate_counter_style_caches(source, None);
        }
        if result.published {
            register_sheet_source(host, source);
        }
    };
    visit_compilation(host, document, sheet, rule_identity, purpose, sheet_id, &mut visit);
    // OPTIMIZATION: The layer order is made from every rule of every sheet of the scope. Rules that name no layer leave
    //               it as it is.
    if purpose == NativeCompilationPurpose::Rules && may_name_layers == MayNameLayers::Yes {
        publish_layer_order_for_sheet(sheet, document);
    }
}

// Has the process keep the rules of `sheet`, a user agent sheet, where it does not yet. No document records them: a user
// agent sheet has no import, no scope and no owning style scope, and declares no transition.
fn publish_user_agent_sheet(sheet: &NativeStyleSheet, document: NodeRef) {
    unsafe extern "C" fn no_import_source(_: *const c_void, _: u64, _: &NativeStyleSheet) -> *const c_void {
        unreachable!("a user agent sheet imports nothing")
    }
    unsafe extern "C" fn no_implicit_scope_root(_: *const c_void) -> u32 {
        unreachable!("a user agent sheet has no implicit scope")
    }
    unsafe extern "C" fn visit_user_agent_rule(
        _: *const c_void,
        _: *const c_void,
        _: u64,
        _: NativeRuleType,
        _: &NativeCompilationContext,
        result: NativeCompilationResult,
    ) -> bool {
        assert!(!result.declares_transitions);
        true
    }
    let callbacks = NativeCompilationCallbacks {
        context: std::ptr::null(),
        import_source: no_import_source,
        implicit_scope_root: no_implicit_scope_root,
        visit_rule: visit_user_agent_rule,
    };
    with_media_environment(document, &mut |environment| {
        // SAFETY: The callbacks are valid for the call.
        unsafe { user_agent_style_sheet_publish(sheet, std::ptr::from_ref(sheet).cast(), environment, &callbacks) };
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
    let owner_count = sheet.engine.owner_count();
    if owner_count == 0 {
        // A constructed sheet remains bound to its constructor document while it is not adopted. Keep that document's
        // compiled copy synchronized so reattachment can reuse it.
        if let Some(document) = sheet.engine.constructor_document() {
            callback(document);
        }
        return;
    }
    let first_document = sheet.engine.owner(0).document();
    if (1..owner_count).all(|index| sheet.engine.owner(index).document() == first_document) {
        callback(first_document);
        return;
    }
    // SAFETY: Sheets are recorded on the main thread.
    unsafe {
        crate::dom::rooted_nodes::with_rooted_node_list(|documents| {
            let mut seen = FastSet::default();
            for index in 0..owner_count {
                let document = sheet.engine.owner(index).document();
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

fn flush_deferred_style_change_events_for_sheet(sheet: &NativeStyleSheet) {
    for_each_document_with_engine_copy(sheet, flush_deferred_style_change_event);
}

fn sheet_can_share_compiled_style_sheet(sheet: &NativeStyleSheet, is_in_import_graph: bool) -> bool {
    if sheet.constructed() || sheet.engine.flag(SHEET_ENGINE_COMPILED_STYLE_SHEET_IS_UNSHAREABLE) {
        return false;
    }
    if is_in_import_graph {
        return false;
    }
    if !sheet.engine.title.is_empty() || sheet.rules().shared_contents().is_none() {
        return false;
    }
    // NB: A link loads a sheet of its own, but the parse cache answers the same text with the same contents, as it does
    //     for style elements: components commonly link each shadow tree to one sheet.
    use crate::dom::node_class::NodeClassId;
    let Some(owner_node) = sheet.owner_node() else {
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
    is_in_import_graph: bool,
) -> u32 {
    if !sheet_can_share_compiled_style_sheet(sheet, is_in_import_graph) {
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
            &mut |compile| with_media_environment(document, compile),
            &mut declares_transitions,
        );
    };
    let mut share: &mut dyn FnMut(&[u8]) = &mut share;
    unsafe extern "C" fn call(share: *mut c_void, base_url: ak::Span<'_, u8>) {
        // SAFETY: The context is the share below, for the duration of the call.
        let share = unsafe { &mut *share.cast::<&mut dyn FnMut(&[u8])>() };
        share(base_url.as_slice());
    }
    // SAFETY: The state of an attaching sheet is live, as is the document.
    unsafe { web_css_sheet_lend_share_base_url(sheet.companion(), document.cell(), (&raw mut share).cast(), call) };
    if declares_transitions {
        note_css_transitions_may_observe_style_changes(document);
    }
    sheet_id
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
        let mut tree_scopes = Vec::with_capacity(sheet.engine.owner_count());
        for index in 0..sheet.engine.owner_count() {
            let owner = sheet.engine.owner(index);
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
            // SAFETY: The owner and the state of the sheet are live.
            let following = unsafe { web_css_scope_following_sheet(owner.cell(), sheet.companion()) };
            // SAFETY: A sheet of a style scope is live.
            let following = unsafe { following.cast::<NativeStyleSheet>().as_ref() };
            record_stylesheet_attached(sheet, owner, following, true);
            // NB: The sheet shares no program, so it is no imported sheet: its rules are its own.
            let engine_sheet = (sheet.constructed() || sheet.engine.engine_sheet_id.get() != 0).then_some(sheet);
            record_stylesheet_conditions(engine_sheet, sheet, owner, sheet.conditions_hold());
        }
    });
    true
}

// A rule arrived in one document's engine. Compile it, and everything it brings with it, into the position it holds
// there.
fn record_style_rule_inserted_in(
    identity: u64,
    changes_environment: bool,
    may_name_layers: MayNameLayers,
    sheet: &NativeStyleSheet,
    document: NodeRef,
) {
    flush_deferred_style_change_event(document);
    let host = host_of(document);
    let sheet_id = sheet_id_for(host, sheet);
    if sheet_id == 0 {
        return;
    }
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
}

fn record_style_rule_inserted(
    main_thread: &mut crate::stage::MainThread<'_>,
    identity: u64,
    changes_environment: bool,
    may_name_layers: MayNameLayers,
    sheet: Option<&NativeStyleSheet>,
) {
    let Some(sheet) = sheet else {
        return;
    };
    if stop_sharing_compiled_style_sheet(main_thread, sheet) {
        return;
    }
    for_each_document_with_engine_copy(sheet, |document| {
        record_style_rule_inserted_in(identity, changes_environment, may_name_layers, sheet, document);
    });
}

fn record_stylesheet_attached(
    sheet: &NativeStyleSheet,
    document_or_shadow_root: NodeRef,
    before: Option<&NativeStyleSheet>,
    is_in_import_graph: bool,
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
        sheet_id = share_compiled_style_sheet(host, sheet, tree_scope, document, is_in_import_graph);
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
    if let Some(sheet_id) = sheet_number(sheet_id) {
        queue_style_change(
            host,
            StyleChange::AttachSheetOccurrence {
                sheet: sheet_id,
                tree_scope,
                identity: sheet.occurrence_id(),
                before: before.map_or(0, NativeStyleSheet::occurrence_id),
                conditions_hold: sheet.conditions_hold(),
            },
        );
    }

    // A constructed sheet can be configured before anything adopts it, so attachment is its first opportunity to
    // publish the condition state.
    if sheet.constructed() {
        // SAFETY: The state of an attaching sheet is live, as is the document.
        unsafe { web_css_sheet_evaluate_media_queries(sheet.companion(), document.cell()) };
        queue_style_change(
            host,
            StyleChange::SetSheetOccurrenceConditions {
                tree_scope,
                identity: sheet.occurrence_id(),
                conditions_hold: sheet.conditions_hold(),
            },
        );
    }

    // Layer ranks belong to the attachment's tree scope. Publishing them while attaching keeps the first transaction
    // for a new shadow tree from matching with the document scope's order. The rule-cache build is too late: it can
    // happen while consuming that transaction's answers.
    // SAFETY: The scope and the state of the sheet are live.
    unsafe { web_css_scope_publish_cascade_layer_order(document_or_shadow_root.cell(), sheet.companion()) };

    // A sheet arrives with a condition state, and that state is otherwise only published when it moves. A constructed
    // sheet is built disabled or given media before anything adopts it, with no scope to publish either to, so an
    // attachment is where the engine hears them - and its media has never been evaluated against a document before
    // this either. A sheet in a style sheet list is announced by the list, which does this for itself.
    // A sheet's rules belong to the sheet, not to an attachment. Compiling them again when the same sheet is adopted
    // into a second scope, or moved from one to another, would give it two copies of every rule.
    if !first_attachment || sheet.shares_compiled_style_sheet() {
        return;
    }
    compile_rules_into(
        host,
        document,
        sheet_id,
        sheet,
        0,
        NativeCompilationPurpose::Rules,
        MayNameLayers::Yes,
    );

    // OPTIMIZATION: Until a document's first style update, the render owner has nothing else to do for it, so it takes
    //               each sheet's rules in as the sheet arrives, beside the parser, rather than the first style update
    //               waiting while it takes in every sheet the document parsed.
    // SAFETY: The document is live.
    if unsafe { web_css_streams_rule_writes(document.cell()) } {
        super::rule_writes::style_engine_stream_rule_writes(host);
    }
}

fn record_stylesheet_rule_conditions(engine_sheet: &NativeStyleSheet, document: NodeRef, gates_non_author_sheet: bool) {
    flush_deferred_style_change_event(document);
    let host = host_of(document);
    // Imported rules inherit the conditions of every enclosing import. Starting at an imported sheet would lose those
    // gates and could re-enable rules beneath a non-matching import.
    with_media_environment(document, &mut |environment| {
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

/// # Safety
///
/// `node` must be a live node.
unsafe fn node_of(main_thread: &crate::stage::MainThread<'_>, node: &NodeCell) -> NodeRef {
    // SAFETY: Guaranteed by the caller.
    unsafe { NodeRef::from_cell(node, main_thread) }
}

/// Adds `owner`, a document or shadow root, to the owners of `sheet`, unless it is one already.
///
/// # Safety
///
/// `owner` must be a live node, and the call made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_style_sheet_add_owner(sheet: &NativeStyleSheet, owner: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: Guaranteed by the caller.
    sheet.add_owner(unsafe { node_of(&main_thread, owner) });
}

/// Removes `owner` from the owners of `sheet`, if it is one.
///
/// # Safety
///
/// As for [`rust_style_sheet_add_owner`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_style_sheet_remove_owner(sheet: &NativeStyleSheet, owner: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: Guaranteed by the caller.
    sheet.remove_owner(unsafe { node_of(&main_thread, owner) });
}

/// The bytes the owners of `sheet` take on the heap.
#[unsafe(no_mangle)]
pub extern "C" fn rust_style_sheet_owners_external_memory_size(sheet: &NativeStyleSheet) -> usize {
    sheet.owners_heap_bytes()
}

/// Whether `owner` is one of the owners of `sheet`.
///
/// # Safety
///
/// As for [`rust_style_sheet_add_owner`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_style_sheet_has_owner(sheet: &NativeStyleSheet, owner: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: Guaranteed by the caller.
    sheet
        .position_of_owner(unsafe { node_of(&main_thread, owner) })
        .is_some()
}

/// Called once `sheet` has taken its place in the sheet list of `document_or_shadow_root`, before `before`, the sheet
/// that follows it there, if any. `is_in_import_graph` says whether the sheet imports, or is imported by, another.
///
/// # Safety
///
/// The node must be live, and the sheets must be live sheets of live states, on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_sheet_record_attached(
    sheet: &NativeStyleSheet,
    document_or_shadow_root: &NodeCell,
    before: Option<&NativeStyleSheet>,
    is_in_import_graph: bool,
) {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { node_of(&main_thread, document_or_shadow_root) };
    record_stylesheet_attached(sheet, node, before, is_in_import_graph);
}

/// Called once `sheet` has left the sheet list of `document_or_shadow_root`.
///
/// # Safety
///
/// As for [`rust_sheet_record_attached`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_sheet_record_detached(sheet: &NativeStyleSheet, document_or_shadow_root: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { node_of(&main_thread, document_or_shadow_root) };
    let document = node.document();
    flush_deferred_style_change_event(document);
    document.document_core().note_style_sheet_set_change();
    let host = host_of(document);
    if sheet_id_for(host, sheet) == 0 {
        return;
    }
    let tree_scope = tree_scope_of(host, node).0;
    let keeps_sharing = sheet.engine.owner_count() != 0;
    super::shared_sheets::detach_occurrences(Some(host), sheet, &[tree_scope], sheet.occurrence_id(), keeps_sharing);
    if sheet.shares_compiled_style_sheet() && !keeps_sharing {
        sheet.set_shares_compiled_style_sheet(false);
        sheet.engine.engine_sheet_id.set(0);
    }
}

/// Called once the conditions of `sheet` in `document_or_shadow_root` came to hold as `conditions_hold` says, where
/// `engine_sheet` is the sheet whose program its rules are in, or null, and the document flushed what it defers.
///
/// # Safety
///
/// As for [`rust_sheet_record_attached`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_sheet_record_conditions(
    engine_sheet: Option<&NativeStyleSheet>,
    sheet: &NativeStyleSheet,
    document_or_shadow_root: &NodeCell,
    conditions_hold: bool,
) {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { node_of(&main_thread, document_or_shadow_root) };
    record_stylesheet_conditions(engine_sheet, sheet, node, conditions_hold);
}

/// Called once the conditions of `sheet` came to hold as `conditions_hold` says, for each of its owners, where
/// `engine_sheet` is the sheet whose program its rules are in, or null.
///
/// # Safety
///
/// As for [`rust_sheet_record_attached`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_sheet_record_conditions_for_owners(
    engine_sheet: Option<&NativeStyleSheet>,
    sheet: &NativeStyleSheet,
    conditions_hold: bool,
) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    crate::dom::rooted_nodes::with_rooted_nodes(&mut main_thread, |_, owners| {
        for index in 0..sheet.engine.owner_count() {
            owners.push(sheet.engine.owner(index));
        }
        for index in 0..owners.len() {
            let owner = owners.get(index);
            if sheet.position_of_owner(owner).is_some() {
                record_stylesheet_conditions(engine_sheet, sheet, owner, conditions_hold);
            }
        }
    });
}

/// Publishes the conditions the rules of `engine_sheet` are gated by in `document`, or, where `document` is null, in
/// each document whose engine holds a copy of it.
///
/// # Safety
///
/// As for [`rust_sheet_record_attached`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_sheet_record_rule_conditions(
    engine_sheet: &NativeStyleSheet,
    document: Option<&NodeCell>,
    gates_non_author_sheet: bool,
) {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    if let Some(document) = document {
        // SAFETY: Guaranteed by the caller.
        let document = unsafe { node_of(&main_thread, document) };
        record_stylesheet_rule_conditions(engine_sheet, document, gates_non_author_sheet);
        return;
    }
    for_each_document_with_engine_copy(engine_sheet, |document| {
        record_stylesheet_rule_conditions(engine_sheet, document, false);
    });
}

/// A rule arrived in a sheet whose rules are compiled in the program of `sheet`, or null. `rule` is the rule, or null
/// for the import rule `identity` names, whose sheet loaded. Compile it, and everything it brings with it, into
/// the position it holds.
///
/// # Safety
///
/// As for [`rust_sheet_record_attached`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_sheet_record_rule_inserted(
    sheet: Option<&NativeStyleSheet>,
    rule: Option<&NativeRule>,
    identity: u64,
) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    let (identity, changes_environment, may_name_layers) = match rule {
        Some(rule) => (
            RuleRef::Materialized(rule).identity(),
            RuleRef::Materialized(rule).change_needs_style_environment_bump(),
            if crate::css::rule::rust_rule_is_style_rule_without_child_rules(rule) {
                MayNameLayers::No
            } else {
                MayNameLayers::Yes
            },
        ),
        None => (identity, true, MayNameLayers::Yes),
    };
    record_style_rule_inserted(&mut main_thread, identity, changes_environment, may_name_layers, sheet);
}

/// A rule left `sheet_it_left`, which detached `detached_import`, if not null, as it did. `compiled_sheet` is the sheet
/// whose program the rules of `sheet_it_left` are in, or null. Retire the identities it compiled into, so nothing it
/// decided keeps deciding.
///
/// # Safety
///
/// As for [`rust_sheet_record_attached`], and the rule and the import must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_sheet_record_rule_removed(
    sheet_it_left: &NativeStyleSheet,
    compiled_sheet: Option<&NativeStyleSheet>,
    rule: &NativeRule,
    detached_import: Option<&NativeStyleSheet>,
) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    if stop_sharing_compiled_style_sheet(&mut main_thread, sheet_it_left) {
        return;
    }
    for_each_document_with_engine_copy(sheet_it_left, |document| {
        flush_deferred_style_change_event(document);
        let host = host_of(document);
        let sheet_id = compiled_sheet.map_or(0, |compiled_sheet| sheet_id_for(host, compiled_sheet));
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

/// A rule of the sheet `sheet` compiles, or null, kept its place and its declarations, and changed what it selects.
///
/// # Safety
///
/// As for [`rust_sheet_record_attached`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_sheet_record_rule_selector_changed(sheet: Option<&NativeStyleSheet>, rule: &NativeRule) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    let Some(sheet) = sheet else {
        return;
    };
    if stop_sharing_compiled_style_sheet(&mut main_thread, sheet) {
        return;
    }
    let identity = RuleRef::Materialized(rule).identity();
    for_each_document_with_engine_copy(sheet, |document| {
        flush_deferred_style_change_event(document);
        let host = host_of(document);
        let sheet_id = sheet_id_for(host, sheet);
        if sheet_id == 0 {
            return;
        }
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

/// A rule of the sheet `sheet` compiles, or null, kept its place and its selector, and changed what it declares.
///
/// # Safety
///
/// As for [`rust_sheet_record_attached`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_sheet_record_rule_declarations_changed(
    sheet: Option<&NativeStyleSheet>,
    rule: &NativeRule,
) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    let Some(sheet) = sheet else {
        return;
    };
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

/// `replace()` swaps a sheet's whole rule list, so there is nothing of the old one to keep.
///
/// # Safety
///
/// As for [`rust_sheet_record_attached`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_sheet_record_rules_replaced(sheet: &NativeStyleSheet) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    if stop_sharing_compiled_style_sheet(&mut main_thread, sheet) {
        return;
    }
    for_each_document_with_engine_copy(sheet, |document| {
        flush_deferred_style_change_event(document);
        let host = host_of(document);
        let sheet_id = sheet_id_for(host, sheet);
        if sheet_id == 0 {
            return;
        }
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

/// Stops sharing the program of `sheet` for good, as its rules are about to change, and answers whether it shared one.
///
/// # Safety
///
/// As for [`rust_sheet_record_attached`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_sheet_stop_sharing_compiled_style_sheet(sheet: &NativeStyleSheet) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    stop_sharing_compiled_style_sheet(&mut main_thread, sheet)
}

/// Settles a style-change boundary deferred by a geometry read in each document whose engine holds a copy of `sheet`,
/// before a rule of it changes its declaration block.
///
/// # Safety
///
/// As for [`rust_sheet_record_attached`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_sheet_flush_deferred_style_change_events(sheet: &NativeStyleSheet) {
    flush_deferred_style_change_events_for_sheet(sheet);
}

/// Has the process keep the rules of `sheet`, a user agent sheet, where it does not yet.
///
/// # Safety
///
/// As for [`rust_sheet_record_attached`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_sheet_publish_user_agent_sheet(sheet: &NativeStyleSheet, document: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: Guaranteed by the caller.
    publish_user_agent_sheet(sheet, unsafe { node_of(&main_thread, document) });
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
    let main_thread = unsafe { main_thread() };
    // SAFETY: Guaranteed by the caller.
    let document = unsafe { node_of(&main_thread, document) };
    let host = host_of(document);
    publish_document_kind(host, document);
    // SAFETY: Guaranteed by the caller.
    let sheets: Vec<&NativeStyleSheet> = sheets.as_slice().iter().map(|&sheet| unsafe { &*sheet }).collect();
    let origins = origins.as_slice();
    let identities: Vec<u64> = sheets.iter().map(|sheet| sheet.identity()).collect();
    // These origins cascade before every author sheet, so each is inserted ahead of the first one rather than appended.
    // Inserting each new sheet before that same successor keeps them in the order they were collected.
    let mut attach = |index: usize, successor: u32| -> u32 {
        let sheet = sheets[index];
        // A user agent sheet's rules are the process's: the first document needing the sheet has them compiled, and
        // each document only notes what its media leave out of them.
        if origins[index] == FfiCascadeOrigin::UserAgent {
            publish_user_agent_sheet(sheet, document);
            let mut sheet_id = 0;
            with_media_environment(document, &mut |environment| {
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
}

/// The state of the sheet the engine of `host` names `identity` as the source of rules of, or null.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_sheet_source(host: &DocumentHost, identity: u64) -> *const c_void {
    host.sheet_inputs()
        .sources
        .borrow()
        .get(&identity)
        .and_then(Weak::upgrade)
        .map_or(std::ptr::null(), |sheet| sheet.companion())
}

/// Visits the states of the constructed sheets the document of `host` keeps alive.
///
/// # Safety
///
/// `visitor` must be a live GC::Cell::Visitor.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn style_engine_visit_constructed_sheets(host: &DocumentHost, visitor: *mut c_void) {
    let companions: Vec<*const c_void> = host
        .sheet_inputs()
        .constructed
        .borrow()
        .values()
        .map(|(sheet, _)| sheet.companion())
        .collect();
    for companion in companions {
        if !companion.is_null() {
            // SAFETY: The document keeps the state alive, and the caller vouches for the visitor.
            unsafe { web_css_sheet_state_visit_edges(companion, visitor) };
        }
    }
}

#[cfg(test)]
mod ffi_test_stubs {
    use super::*;

    #[unsafe(no_mangle)]
    extern "C" fn web_css_flush_deferred_style_change_event(_: &NodeCell) {}
    #[unsafe(no_mangle)]
    extern "C" fn web_css_style_engine_host(_: &NodeCell) -> *const c_void {
        std::ptr::null()
    }
    #[unsafe(no_mangle)]
    extern "C" fn web_css_lend_media_environment(
        _: &NodeCell,
        _: *mut c_void,
        _: unsafe extern "C" fn(*mut c_void, FfiMediaEnvironment<'_>),
    ) {
    }
    #[unsafe(no_mangle)]
    extern "C" fn web_css_take_in_pending_style_arrivals(_: &NodeCell) {}
    #[unsafe(no_mangle)]
    extern "C" fn web_css_note_css_transitions_may_observe_style_changes(_: &NodeCell) {}
    #[unsafe(no_mangle)]
    extern "C" fn web_css_streams_rule_writes(_: &NodeCell) -> bool {
        false
    }
    #[unsafe(no_mangle)]
    extern "C" fn web_css_sheet_lend_share_base_url(
        _: *const c_void,
        _: &NodeCell,
        _: *mut c_void,
        _: unsafe extern "C" fn(*mut c_void, ak::Span<'_, u8>),
    ) {
    }
    #[unsafe(no_mangle)]
    extern "C" fn web_css_sheet_evaluate_media_queries(_: *const c_void, _: &NodeCell) {}
    #[unsafe(no_mangle)]
    extern "C" fn web_css_sheet_state_ref(_: *const c_void) {}
    #[unsafe(no_mangle)]
    extern "C" fn web_css_sheet_state_unref(_: *const c_void) {}
    #[unsafe(no_mangle)]
    extern "C" fn web_css_sheet_state_visit_edges(_: *const c_void, _: *mut c_void) {}
    #[unsafe(no_mangle)]
    extern "C" fn web_css_scope_publish_cascade_layer_order(_: &NodeCell, _: *const c_void) {}
    #[unsafe(no_mangle)]
    extern "C" fn web_css_scope_following_sheet(_: &NodeCell, _: *const c_void) -> *const c_void {
        std::ptr::null()
    }
    #[unsafe(no_mangle)]
    extern "C" fn web_css_scope_invalidate_counter_style_cache(_: &NodeCell) {}
}
