/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The style sheets of a document or shadow root, in the order they cascade: its CSS style sheets in tree order, its
//! adopted sheets, and a document's injected author sheets. A document also holds its view transition sheet, which
//! cascades in the user agent origin.

use super::non_author_sheets::{
    NonAuthorOrigin, UserSheets, build_user_sheets_if_needed, non_author_sheets, record_non_author_sheets,
};
use super::rule_cache::{
    PublishedPositionTryRules, StyleRuleCache, give_up_animation_keyframes, give_up_position_try_rules,
};
use super::sheet_imports::collect_imports;
use super::sheet_input::{self, FfiSheetFontsChange, RecordInEngine, host_of, node};
use super::sheet_parsing::parse_the_rules_of_a_style_sheet;
use crate::css::counter_representation::RegisteredCounterStyles;
use crate::css::counter_style::CounterStyleRules;
use crate::css::media_list::MediaList;
use crate::css::parser::syntax_parser::parse_shared_stylesheet;
use crate::css::parser::value_parser::{ParseContext, RandomFunctionIndex};
use crate::css::rule::NativeRuleList;
use crate::css::style::sheet_input::host_if_made;
use crate::css::style_compute::FfiLengthResolutionContext;
use crate::css::style_sheet::{NativeStyleSheet, NativeStyleSheetFlag, StyleSheetSource};
use crate::dom::bindings::OnMainThread;
use crate::dom::document_shadow_roots::{self, ShadowRootList, shadow_roots};
use crate::dom::element::as_element;
use crate::dom::node::NodeCell;
use crate::dom::node_ref::NodeRef;
use crate::dom::page_snapshot::saved_document::DocumentHead;
use crate::dom::queries::{DOCUMENT_POSITION_FOLLOWING, compare_document_position};
use crate::dom::strings::{StringField, equals_ignoring_ascii_case};
use crate::dom::trace::WrappableMember;
use crate::html::base::is_in_a_document_tree;
use crate::html::presentational_hints::attribute;
use crate::render_state::BegunRead;
use crate::stage::MainThread;
use crate::stage::MayRunScript;
use libgc_api::Trace;
use libsnapshot_rust::{SnapshotInParts, Writer};
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::Arc;

/// A sheet that a scope, an element, a font face or an object of CSSOM holds. A sheet that nothing holds this way is
/// dead: it forgets its documents, though a reference to it may live on.
pub struct ScopeSheet(Rc<NativeStyleSheet>);

/// A sheet whose references a raw pointer can carry.
pub(crate) trait RawSheet: std::ops::Deref<Target = NativeStyleSheet> + Sized {
    fn into_raw(self) -> *const NativeStyleSheet;

    /// The sheet that `into_raw()` gave up, whose references it takes back.
    ///
    /// # Safety
    ///
    /// `sheet` must come from `into_raw()` of the same type, once.
    unsafe fn from_raw(sheet: *const NativeStyleSheet) -> Self;
}

impl SnapshotInParts for ScopeSheet {
    fn refuse_what_files_lack(&self, writer: &mut Writer<'_>) {
        self.0.refuse_what_files_lack(writer);
    }
}

impl RawSheet for Rc<NativeStyleSheet> {
    fn into_raw(self) -> *const NativeStyleSheet {
        Rc::into_raw(self)
    }

    unsafe fn from_raw(sheet: *const NativeStyleSheet) -> Self {
        // SAFETY: Guaranteed by the caller.
        unsafe { Rc::from_raw(sheet) }
    }
}

impl RawSheet for ScopeSheet {
    fn into_raw(self) -> *const NativeStyleSheet {
        Rc::as_ptr(&std::mem::ManuallyDrop::new(self).0)
    }

    unsafe fn from_raw(sheet: *const NativeStyleSheet) -> Self {
        // SAFETY: Guaranteed by the caller.
        Self(unsafe { Rc::from_raw(sheet) })
    }
}

impl ScopeSheet {
    /// A new sheet of `document`, or of no document, whose imports start to load.
    pub(crate) fn create(
        document: Option<NodeRef>,
        rules: Rc<NativeRuleList>,
        media: MediaList,
        source: StyleSheetSource,
    ) -> Self {
        // SAFETY: The document is only reached on the main thread.
        let mut main_thread = MainThread::of(unsafe { crate::dom::bindings::OnMainThreadByContract::new() });
        let sheet = NativeStyleSheet::with_source(rules, media, source);
        Self::for_document(&mut main_thread, &sheet, document)
    }

    /// Holds `sheet`, a new sheet of `document`, or of no document, whose imports start to load.
    pub(super) fn for_document(
        main_thread: &mut MainThread<'_>,
        sheet: &NativeStyleSheet,
        document: Option<NodeRef>,
    ) -> Self {
        let sheet = Self::new(sheet);
        sheet.engine.parsing_document.set(document.map(NodeRef::pointer));
        collect_imports(main_thread, &sheet);
        sheet
    }

    pub fn new(sheet: &NativeStyleSheet) -> Self {
        sheet.hold();
        Self(sheet.retained())
    }

    /// A new sheet without rules that script constructs, whose constructor document is `document`.
    pub fn create_constructed(
        cx: impl OnMainThread,
        document: &NodeCell,
        media: MediaList,
        source: StyleSheetSource,
    ) -> Self {
        let document = crate::dom::bindings::node(cx, document);
        let sheet = Self::create(Some(document), NativeRuleList::new(Vec::new(), None), media, source);
        sheet.engine.constructor_document.set(Some(document.pointer()));
        sheet
    }
}

impl Clone for ScopeSheet {
    fn clone(&self) -> Self {
        Self::new(self)
    }
}

// SAFETY: Visits the sheet.
unsafe impl Trace for ScopeSheet {
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        self.0.trace(visitor);
    }
}

impl std::ops::Deref for ScopeSheet {
    type Target = NativeStyleSheet;

    fn deref(&self) -> &NativeStyleSheet {
        &self.0
    }
}

impl Drop for ScopeSheet {
    fn drop(&mut self) {
        self.0.let_go();
    }
}

/// The origin of a style sheet that is added to a document from outside of it, such as by a WebExtension. The sheet
/// takes part in the cascade with its origin, but is not in any StyleSheetList and no script of the document can reach
/// it. One of the user origin follows the user style sheet, and applies in shadow trees as that does. One of the author
/// origin follows every author style sheet of the document, the adopted ones included, and applies to the document tree
/// only.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum FfiInjectedOrigin {
    User,
    Author,
}

struct InjectedSheet {
    origin: FfiInjectedOrigin,
    text: ak::Utf16String,
    sheet: ScopeSheet,
}

/// StyleScopeFlags: whether the style engine holds a named layer order the scope published.
pub const STYLE_SCOPE_HAS_PUBLISHED_NAMED_LAYER_ORDER: u16 = 1 << 0;
/// StyleScopeFlags: whether the style engine holds a `@keyframes` row the scope published.
pub const STYLE_SCOPE_HAS_PUBLISHED_ANIMATION_KEYFRAMES: u16 = 1 << 1;
/// StyleScopeFlags: whether the style engine holds the layer order and keyframes of the scope as its rule cache
/// resolved them.
pub const STYLE_SCOPE_HAS_PUBLISHED_RULE_CACHE: u16 = 1 << 2;
/// StyleScopeFlags: whether a document's user style sheet needs to be built anew.
pub const STYLE_SCOPE_USER_STYLE_SHEET_NEEDS_UPDATE: u16 = 1 << 3;
/// StyleScopeFlags: the state of the counter style cache of the scope.
pub const STYLE_SCOPE_NEEDS_COUNTER_STYLE_CACHE_UPDATE: u16 = 1 << 4;
pub const STYLE_SCOPE_IS_DOING_COUNTER_STYLE_CACHE_UPDATE: u16 = 1 << 5;
pub const STYLE_SCOPE_SHEETS_DEFINE_COUNTER_STYLES: u16 = 1 << 6;
pub const STYLE_SCOPE_HAS_BUILT_COUNTER_STYLE_CACHE: u16 = 1 << 7;
/// StyleScopeFlags: whether the layout node arena received the counter styles of the scope, and whether it did with a
/// parent scope, see PublishedCounterStyles.
pub const STYLE_SCOPE_HAS_PUBLISHED_COUNTER_STYLE_ENVIRONMENT: u16 = 1 << 8;
pub const STYLE_SCOPE_HAS_PUBLISHED_PARENT_COUNTER_STYLE_SCOPE: u16 = 1 << 9;
/// StyleScopeFlags: whether a length in a counter style that the scope registers resolved against the viewport.
pub const STYLE_SCOPE_COUNTER_STYLES_READ_THE_VIEWPORT: u16 = 1 << 10;
/// Whether the scope has ever owned a sheet that could name a layer, even while disabled.
const STYLE_SCOPE_SHEETS_MAY_NAME_LAYERS: u16 = 1 << 11;

pub(crate) fn has_content_blocker_sheet(document: NodeRef) -> bool {
    document
        .document_core()
        .style_engine_host()
        .is_some_and(|host| host.non_author_sheets().content_blocker_sheet() != 0)
}

/// The STYLE_SCOPE_* flags a document or shadow root starts with, which it keeps beside its StyleScopeField.
pub(crate) const STYLE_SCOPE_INITIAL_FLAGS: u16 =
    STYLE_SCOPE_USER_STYLE_SHEET_NEEDS_UPDATE | STYLE_SCOPE_NEEDS_COUNTER_STYLE_CACHE_UPDATE;

/// StyleScopeFlags: whether an element of the document is in the SVG or the MathML namespace, which has a user agent
/// sheet of its own. The flag stays though the element leaves, as changing the set invalidates every rule cache.
pub(super) const STYLE_SCOPE_NEEDS_SVG_SHEET: u16 = 1 << 12;
pub(super) const STYLE_SCOPE_NEEDS_MATHML_SHEET: u16 = 1 << 13;

#[derive(SnapshotInParts)]
pub struct StyleScopeData {
    #[snapshot(made_again = "from the settings of the browser")]
    pub(super) user_sheets: RefCell<UserSheets>,
    /// Changes whenever the injected sheets of the user origin do.
    #[snapshot(made_again = "tells the states of one page from each other")]
    pub(super) injected_user_sheets_version: Cell<u64>,
    /// What the scope's sheets define that is about the program rather than about any element.
    #[snapshot(made_again = "as style runs again")]
    rule_cache: Cell<Option<Box<StyleRuleCache>>>,
    /// The `@position-try` rules the style engine holds of the scope.
    #[snapshot(made_again = "as style runs again")]
    published_position_try_rules: Cell<Option<Box<PublishedPositionTryRules>>>,
    /// The counter styles the scope registers.
    #[snapshot(made_again = "as style runs again")]
    counter_styles: Cell<Option<Arc<RegisteredCounterStyles>>>,
    #[snapshot(made_again = "as style runs again")]
    counter_style_environment_identity: Cell<u64>,
    /// What the layout node arena last received from the scope, see PublishedCounterStyles.
    #[snapshot(made_again = "as style runs again")]
    published_counter_style_environment_identity: Cell<u64>,
    #[snapshot(made_again = "as style runs again")]
    published_parent_counter_style_scope: Cell<u32>,
    /// https://drafts.csswg.org/cssom/#documentorshadowroot-document-or-shadow-root-css-style-sheets
    #[snapshot(in_parts)]
    sheets: RefCell<Vec<ScopeSheet>>,
    /// The sheets of the array of adoptedStyleSheets of the main world, as the array held them after it last changed.
    #[snapshot(refused = "an adopted style sheet")]
    adopted: RefCell<Vec<Rc<NativeStyleSheet>>>,
    /// The sheets added to a document, or by DevTools to a shadow root, from outside of it, see FfiInjectedOrigin.
    #[snapshot(refused = "a style sheet of an extension or of DevTools")]
    injected: RefCell<Vec<InjectedSheet>>,
    #[snapshot(refused = "a view transition")]
    view_transition_sheet: RefCell<Option<ScopeSheet>>,
    /// https://drafts.csswg.org/cssom/#preferred-css-style-sheet-set-name
    #[snapshot(in_part = DocumentHead::preferred_css_style_sheet_set_name)]
    preferred_css_style_sheet_set_name: RefCell<Option<ak::Utf16String>>,
    /// What the style engine still holds of the scopes of the shadow roots that left a document.
    #[snapshot(made_again = "as style runs again")]
    departed_scopes: RefCell<Vec<DepartedScope>>,
    /// The generation of the style sheet set of a document when its scopes last published their rule caches.
    #[snapshot(made_again = "as style runs again")]
    rule_caches_published_generation: Cell<Option<u64>>,
}

/// The sheets of a document or shadow root, made as the scope first takes a sheet in.
#[repr(transparent)]
pub struct StyleScopeField(Cell<*mut StyleScopeData>);

// SAFETY: Visits every sheet the scope holds.
unsafe impl Trace for StyleScopeField {
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        let Some(data) = self.get() else {
            return;
        };
        // SAFETY: Tracing runs while the main thread, which alone changes the lists, is stopped.
        unsafe {
            data.user_sheets
                .try_borrow_unguarded()
                .into_iter()
                .for_each(|sheets| sheets.trace(visitor));
            data.sheets
                .try_borrow_unguarded()
                .into_iter()
                .flatten()
                .for_each(|sheet| sheet.trace(visitor));
            data.injected
                .try_borrow_unguarded()
                .into_iter()
                .flatten()
                .for_each(|injected| injected.sheet.trace(visitor));
            data.view_transition_sheet
                .try_borrow_unguarded()
                .into_iter()
                .flatten()
                .for_each(|sheet| sheet.trace(visitor));
        }
    }
}

impl StyleScopeField {
    pub(crate) const fn new() -> Self {
        Self(Cell::new(std::ptr::null_mut()))
    }

    pub(super) fn get(&self) -> Option<&StyleScopeData> {
        // SAFETY: The data lives until release().
        unsafe { self.0.get().as_ref() }
    }

    pub(super) fn ensure(&self) -> &StyleScopeData {
        if self.0.get().is_null() {
            self.0.set(Box::into_raw(Box::new(StyleScopeData {
                user_sheets: RefCell::default(),
                injected_user_sheets_version: Cell::new(0),
                rule_cache: Cell::default(),
                published_position_try_rules: Cell::default(),
                counter_styles: Cell::default(),
                counter_style_environment_identity: Cell::new(0),
                published_counter_style_environment_identity: Cell::new(0),
                published_parent_counter_style_scope: Cell::new(0),
                sheets: RefCell::default(),
                adopted: RefCell::default(),
                injected: RefCell::default(),
                view_transition_sheet: RefCell::default(),
                preferred_css_style_sheet_set_name: RefCell::default(),
                departed_scopes: RefCell::default(),
                rule_caches_published_generation: Cell::new(None),
            })));
        }
        self.get().expect("the data was just made")
    }

    /// Lets go of the sheets, as the document or shadow root dies.
    pub(crate) fn release(&self) {
        let data = self.0.replace(std::ptr::null_mut());
        if !data.is_null() {
            // SAFETY: ensure() made the data, which nothing reads after this.
            drop(unsafe { Box::from_raw(data) });
        }
    }
}

impl SnapshotInParts for StyleScopeField {
    fn refuse_what_files_lack(&self, writer: &mut Writer<'_>) {
        if let Some(data) = self.get() {
            data.refuse_what_files_lack(writer);
        }
    }
}

pub(super) fn field_of(scope: NodeRef) -> &'static StyleScopeField {
    let field = match scope.shadow_root_core() {
        Some(core) => core.style_scope(),
        None => scope.document_core().style_scope(),
    };
    // SAFETY: Whoever names the scope holds it, which keeps its field alive.
    unsafe { &*std::ptr::from_ref(field) }
}

fn data_of(scope: NodeRef) -> &'static StyleScopeData {
    field_of(scope).ensure()
}

pub(super) fn flags_of(scope: NodeRef) -> &'static Cell<u16> {
    let flags = match scope.shadow_root_core() {
        Some(core) => core.style_scope_flags(),
        None => scope.document_core().style_scope_flags(),
    };
    // SAFETY: Whoever names the scope holds it, which keeps its flags alive.
    unsafe { &*std::ptr::from_ref(flags) }
}

/// An adopted sheet, unless it died before the array that held it changed.
fn live(sheet: &Rc<NativeStyleSheet>) -> Option<&NativeStyleSheet> {
    Some(&**sheet).filter(|sheet| sheet.is_held())
}

/// Calls `callback` with the sheet `sheet_of` reads from each entry of `list` that has one, borrowing the list only
/// while it reads an entry, as the callback may change it.
fn for_each_in<T>(
    list: &RefCell<Vec<T>>,
    sheet_of: impl Fn(&T) -> Option<&NativeStyleSheet>,
    callback: &mut dyn FnMut(&NativeStyleSheet),
) {
    for index in 0.. {
        let Some(sheet) = list
            .borrow()
            .get(index)
            .map(|entry| sheet_of(entry).map(NativeStyleSheet::retained))
        else {
            return;
        };
        if let Some(sheet) = sheet {
            callback(&sheet);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum FfiScopeSheets {
    /// The CSS style sheets of the scope.
    List,
    /// The CSS style sheets and the adopted sheets of the scope.
    ListAndAdopted,
    /// The sheets of the author origin that cascade in the scope, in cascade order.
    Active,
    /// The injected sheets of the user origin.
    InjectedUser,
}

pub(crate) fn for_each_sheet(scope: NodeRef, which: FfiScopeSheets, callback: &mut dyn FnMut(&NativeStyleSheet)) {
    let Some(data) = field_of(scope).get() else {
        return;
    };
    let enabled =
        |sheet: &NativeStyleSheet| which != FfiScopeSheets::Active || !sheet.flag(NativeStyleSheetFlag::Disabled);
    if which != FfiScopeSheets::InjectedUser {
        for_each_in(
            &data.sheets,
            |entry| Some(&*entry.0).filter(|sheet| enabled(sheet)),
            callback,
        );
        if which == FfiScopeSheets::List {
            return;
        }
        for_each_in(
            &data.adopted,
            |sheet| live(sheet).filter(|sheet| enabled(sheet)),
            callback,
        );
        if which == FfiScopeSheets::ListAndAdopted {
            return;
        }
    }
    let origin = if which == FfiScopeSheets::Active {
        FfiInjectedOrigin::Author
    } else {
        FfiInjectedOrigin::User
    };
    for_each_in(
        &data.injected,
        |injected| (injected.origin == origin).then_some(&*injected.sheet.0),
        callback,
    );
}

pub(super) fn has_counter_style_rules(sheet: &NativeStyleSheet) -> bool {
    let mut has = crate::css::rule::read::rule_list_has_counter_style_rules(sheet.rules());
    sheet.for_each_loaded_import(|imported| has = has || has_counter_style_rules(imported));
    has
}

/// Has `scope` drop what it collected from its sheets, and its counter styles where `has_counter_style_rules` or its
/// sheets define some.
pub(super) fn scope_sheet_changed(scope: NodeRef, has_counter_style_rules: bool) {
    invalidate_style_cache(scope);
    if has_counter_style_rules || has_flag(scope, STYLE_SCOPE_SHEETS_DEFINE_COUNTER_STYLES) {
        invalidate_counter_style_cache(scope);
    }
}

/// Note imports and layers on attachment and when CSSOM changes a sheet.
pub(super) fn note_possible_layers(scope: NodeRef, sheet: &NativeStyleSheet) {
    if sheet.rule_sheet().may_name_layers() {
        set_flag(scope, STYLE_SCOPE_SHEETS_MAY_NAME_LAYERS, true);
    }
}

pub(super) fn invalidate_rule_caches_of_owners(sheet: &NativeStyleSheet) {
    if !sheet.engine.owners.is_empty() {
        invalidate_rule_caches_of_owners_after_edit(sheet, has_counter_style_rules(sheet));
    }
}

/// `edits_counter_styles` tells if the rules that arrived in or left `sheet` can hold a `@counter-style` rule.
pub(super) fn invalidate_rule_caches_of_owners_after_edit(sheet: &NativeStyleSheet, edits_counter_styles: bool) {
    for index in 0..sheet.engine.owners.len() {
        let owner = sheet.engine.owners.get(index);
        note_possible_layers(owner, sheet);
        scope_sheet_changed(owner, edits_counter_styles);
    }
}

fn invalidate_rule_cache_after_style_sheet_change(scope: NodeRef, sheet: &NativeStyleSheet) {
    if sheet.rules().is_empty() {
        return;
    }
    scope_sheet_changed(scope, has_counter_style_rules(sheet));
}

fn synchronize_css_connected_font_order(main_thread: &mut MainThread<'_>, scope: NodeRef, sheet: &NativeStyleSheet) {
    if scope.is_document() {
        sheet_input::sheet_fonts(main_thread, sheet, Some(scope), FfiSheetFontsChange::ConnectedFontOrder);
    }
}

/// The sheet that follows `sheet` in the cascade order of `scope`, or none.
pub(super) fn following_sheet(scope: NodeRef, sheet: &NativeStyleSheet) -> Option<Rc<NativeStyleSheet>> {
    let data = field_of(scope).get()?;
    // The list is kept in DOM tree order, so the sheet that now follows this one is its successor in cascade order too.
    {
        let sheets = data.sheets.borrow();
        if let Some(position) = sheets.iter().position(|entry| std::ptr::eq(&raw const *entry.0, sheet))
            && let Some(following) = sheets.get(position + 1)
        {
            return Some(following.0.clone());
        }
    }
    // https://drafts.csswg.org/cssom/#documentorshadowroot-final-css-style-sheets
    // Adopted sheets cascade after every sheet in the list, whenever either arrived, so the last sheet of the list is
    // followed by the first adopted one rather than by nothing.
    if let Some(first) = data.adopted.borrow().iter().find_map(|sheet| live(sheet)) {
        return Some(first.retained());
    }
    first_injected_author_sheet(data)
}

// Injected author sheets cascade after every sheet of the document, adopted or not.
fn first_injected_author_sheet(data: &StyleScopeData) -> Option<Rc<NativeStyleSheet>> {
    data.injected
        .borrow()
        .iter()
        .find(|injected| injected.origin == FfiInjectedOrigin::Author)
        .map(|injected| injected.sheet.0.clone())
}

/// Whether `scope` can have a cascade layer order to publish or to clear once `sheet` is in it. The scope may not own
/// the sheet yet.
pub(super) fn may_have_layer_order_with(scope: NodeRef, sheet: &NativeStyleSheet) -> bool {
    has_flag(
        scope,
        STYLE_SCOPE_SHEETS_MAY_NAME_LAYERS | STYLE_SCOPE_HAS_PUBLISHED_NAMED_LAYER_ORDER,
    ) || sheet.rule_sheet().may_name_layers()
}

/// Publishes the cascade layer order of `scope`, counting `pending_attachment` as attached: an adopted sheet is
/// announced before the array stores it, and its layer order crosses the same transaction boundary as its rules.
pub(super) fn publish_cascade_layer_order(
    _main_thread: &mut MainThread<'_>,
    scope: NodeRef,
    mut pending_attachment: Option<&NativeStyleSheet>,
) {
    if pending_attachment.is_some_and(|sheet| !may_have_layer_order_with(scope, sheet)) {
        return;
    }
    let mut sheets = Vec::new();
    for_each_sheet(scope, FfiScopeSheets::Active, &mut |sheet| {
        if pending_attachment.is_some_and(|pending| std::ptr::eq(pending, sheet)) {
            pending_attachment = None;
        }
        if sheet.media_matches() && sheet.rule_sheet().may_name_layers() {
            sheets.push(sheet.retained());
        }
    });
    if let Some(pending) = pending_attachment
        && !pending.flag(NativeStyleSheetFlag::Disabled)
        && pending.media_matches()
        && pending.rule_sheet().may_name_layers()
    {
        sheets.push(pending.retained());
    }
    let document = scope.document();
    // NB: The user sheets rank in the scope of the document, whichever tree an element they style is in.
    let mut user_sheets = Vec::new();
    if scope.is_document() {
        non_author_sheets(document, NonAuthorOrigin::User, &mut |sheet| {
            if sheet.media_matches() && sheet.rule_sheet().may_name_layers() {
                user_sheets.push(sheet.retained());
            }
        });
    }
    let flags = flags_of(scope);
    let previously_had_layers = flags.get() & STYLE_SCOPE_HAS_PUBLISHED_NAMED_LAYER_ORDER != 0;
    if sheets.is_empty() && user_sheets.is_empty() && !previously_had_layers {
        return;
    }
    let host = sheet_input::host_of(document);
    let tree_scope = sheet_input::tree_scope_of(host, scope);
    let has_layers = crate::css::style_sheet::publish_layer_order(
        &sheets,
        &user_sheets,
        host,
        tree_scope.0,
        previously_had_layers,
        || {
            sheet_input::join_deferred_style_change_event_to_next_update(document);
        },
    );
    let others = flags.get() & !STYLE_SCOPE_HAS_PUBLISHED_NAMED_LAYER_ORDER;
    flags.set(if has_layers {
        others | STYLE_SCOPE_HAS_PUBLISHED_NAMED_LAYER_ORDER
    } else {
        others
    });
}

fn is_owned_before(sheet: &ScopeSheet, owner_node: NodeRef) -> bool {
    let existing = sheet
        .engine
        .owner_node()
        .expect("a sheet of a style sheet list has an owner node");
    compare_document_position(existing, owner_node) & DOCUMENT_POSITION_FOLLOWING != 0
}

fn insert_sheet_in_tree_order(sheets: &mut Vec<ScopeSheet>, sheet: ScopeSheet) {
    let owner_node = sheet
        .engine
        .owner_node()
        .expect("a sheet of a style sheet list has an owner node");
    // OPTIMIZATION: A sheet usually arrives after all others. Each comparison can walk all siblings of the owner nodes.
    let index = if sheets.last().is_none_or(|last| is_owned_before(last, owner_node)) {
        sheets.len()
    } else {
        sheets.partition_point(|existing| is_owned_before(existing, owner_node))
    };
    sheets.insert(index, sheet);
}

fn add_sheet(main_thread: &mut MainThread<'_>, scope: NodeRef, entry: ScopeSheet, record: RecordInEngine) {
    let sheet = &*entry.0.clone();
    sheet_input::add_owner(main_thread, sheet, scope);
    insert_sheet_in_tree_order(&mut data_of(scope).sheets.borrow_mut(), entry);
    synchronize_css_connected_font_order(main_thread, scope, sheet);
    if record == RecordInEngine::Yes {
        let following = following_sheet(scope, sheet);
        sheet_input::record_stylesheet_attached(main_thread, sheet, scope, following.as_deref());
    }
    // NOTE: We evaluate media queries immediately when adding a new sheet.
    //       This coalesces the full document style invalidations.
    //       If we don't do this, we invalidate now, and then again when Document updates media rules.
    sheet_input::evaluate_media_queries(main_thread, sheet, scope.document());
    // A sheet whose media does not match contributes nothing, so its rules can reach no element.
    if record == RecordInEngine::Yes {
        sheet_input::record_stylesheet_conditions_in_scope(main_thread, sheet, scope);
    }
    invalidate_rule_cache_after_style_sheet_change(scope, sheet);
}

fn take_sheet(scope: NodeRef, sheet: &NativeStyleSheet) -> ScopeSheet {
    let mut sheets = data_of(scope).sheets.borrow_mut();
    let position = sheets
        .iter()
        .position(|entry| std::ptr::eq(&raw const *entry.0, sheet))
        .expect("the sheet is in the list");
    sheets.remove(position)
}

/// Takes `sheet` out of the list of `scope`, and answers its entry, which keeps its state alive.
fn remove_sheet(
    main_thread: &mut MainThread<'_>,
    scope: NodeRef,
    sheet: &NativeStyleSheet,
    record: RecordInEngine,
) -> ScopeSheet {
    sheet_input::remove_owner(main_thread, sheet, scope);
    let entry = take_sheet(scope, sheet);
    synchronize_css_connected_font_order(main_thread, scope, sheet);
    if record == RecordInEngine::Yes {
        sheet_input::record_stylesheet_detached(main_thread, sheet, scope);
    }
    invalidate_rule_cache_after_style_sheet_change(scope, sheet);
    entry
}

// https://www.w3.org/TR/cssom/#add-a-css-style-sheet
fn add_a_css_style_sheet(main_thread: &mut MainThread<'_>, scope: NodeRef, entry: ScopeSheet, record: RecordInEngine) {
    let sheet = &*entry.0.clone();
    // 1. Add the CSS style sheet to the list of document or shadow root CSS style sheets at the appropriate location.
    //    The remainder of these steps deal with the disabled flag.
    add_sheet(main_thread, scope, entry, record);

    // 2. If the disabled flag is set, then return.
    if sheet.flag(NativeStyleSheetFlag::Disabled) {
        return;
    }

    // 3. If the title is not the empty string, the alternate flag is unset, and preferred CSS style sheet set name is
    //    the empty string change the preferred CSS style sheet set name to the title.
    let title = &sheet.engine.title;
    let alternate = sheet.flag(NativeStyleSheetFlag::Alternate);
    let preferred = &data_of(scope).preferred_css_style_sheet_set_name;
    if !title.is_empty() && !alternate && preferred.borrow().is_none() {
        *preferred.borrow_mut() = Some(title.to_utf16_string());
    }

    // 4. If any of the following is true, then unset the disabled flag and return:
    //    - The title is the empty string.
    //    - The last CSS style sheet set name is null and the title is a case-sensitive match for the preferred CSS
    //      style sheet set name.
    //    - The title is a case-sensitive match for the last CSS style sheet set name.
    // NOTE: We don't enable alternate sheets with an empty title.  This isn't directly mentioned in the algorithm steps,
    //       but the HTML specification says that the title element must be specified with a non-empty value for
    //       alternative style sheets.
    //       See: https://html.spec.whatwg.org/multipage/links.html#the-link-is-an-alternative-stylesheet
    // NB: Nothing sets the last CSS style sheet set name, so it is null.
    let matches_preferred = || {
        preferred
            .borrow()
            .as_ref()
            .is_some_and(|preferred| equals_ignoring_ascii_case(title.units(), preferred.as_units()))
    };
    if (title.is_empty() && !alternate) || (!title.is_empty() && matches_preferred()) {
        sheet_input::change_disabled_flag(main_thread, sheet, false);
        return;
    }

    // 5. Set the disabled flag.
    sheet_input::change_disabled_flag(main_thread, sheet, true);
}

/// The document or shadow root whose CSS style sheets hold those of `element`.
pub(crate) fn style_scope_of(element: NodeRef) -> NodeRef {
    let root = element.root();
    if root.is_shadow_root() {
        root
    } else {
        element.document()
    }
}

/// The document or shadow root whose list holds `sheet`, which has an owner node.
fn single_owner(sheet: &NativeStyleSheet) -> NodeRef {
    assert_eq!(sheet.engine.owners.len(), 1);
    sheet.engine.owners.get(0)
}

pub(crate) fn initialize_a_css_style_sheet(
    main_thread: &mut MainThread<'_>,
    owner_node: NodeRef,
    entry: ScopeSheet,
    alternate: bool,
    origin_clean: bool,
    record: RecordInEngine,
) {
    let sheet = &*entry;
    let element = as_element(main_thread, owner_node);
    let title = if is_in_a_document_tree(owner_node) {
        attribute(element, ak::fly_string_raw!("title")).map(StringField::to_utf16_string)
    } else {
        None
    };
    sheet.engine.owner_node.set(Some(owner_node.pointer()));
    let media = attribute(element, ak::fly_string_raw!("media"));
    sheet
        .media()
        .set_media_text(media.map_or(ak::Utf16StringUnits::Ascii(&[]), StringField::units));
    sheet_input::take_in_changed_media(main_thread, sheet, false);
    // SAFETY: Nothing borrows the title of the sheet.
    drop(unsafe { sheet.engine.title.replace(title.unwrap_or_default()) });
    sheet.set_flag(NativeStyleSheetFlag::Alternate, alternate);
    sheet.set_flag(NativeStyleSheetFlag::OriginClean, origin_clean);

    // 2. Then run the add a CSS style sheet steps for the newly created CSS style sheet.
    add_a_css_style_sheet(main_thread, style_scope_of(owner_node), entry, record);
}

// https://www.w3.org/TR/cssom/#remove-a-css-style-sheet
pub(crate) fn remove_a_css_style_sheet(
    main_thread: &mut MainThread<'_>,
    scope: NodeRef,
    sheet: &NativeStyleSheet,
    record: RecordInEngine,
) -> ScopeSheet {
    // 1. Remove the CSS style sheet from the list of document or shadow root CSS style sheets.
    let entry = remove_sheet(main_thread, scope, sheet, record);

    // 2. Set the CSS style sheet’s parent CSS style sheet, owner node and owner CSS rule to null.
    // NB: A sheet of the list has no parent CSS style sheet and no owner CSS rule.
    sheet.engine.owner_node.set(None);
    entry
}

/// Removes `sheet`, which has an owner node, from the list that holds it.
pub(crate) fn remove_from_its_list(main_thread: &mut MainThread<'_>, sheet: &NativeStyleSheet) {
    remove_a_css_style_sheet(main_thread, single_owner(sheet), sheet, RecordInEngine::Yes);
}

/// Moves `sheet`, whose owner node moved, from the list that holds it to its place in the list of its owner node.
pub(crate) fn move_sheet(main_thread: &mut MainThread<'_>, sheet: &NativeStyleSheet) {
    let source = single_owner(sheet);
    let destination = style_scope_of(sheet.engine.owner_node().expect("a sheet of a list has an owner node"));
    if source != destination {
        let entry = remove_sheet(main_thread, source, sheet, RecordInEngine::Yes);
        add_sheet(main_thread, destination, entry, RecordInEngine::Yes);
        return;
    }
    let entry = take_sheet(source, sheet);
    let owner_node = sheet.engine.owner_node().expect("a sheet of a list has an owner node");
    {
        let mut sheets = data_of(source).sheets.borrow_mut();
        // Sheets whose owner nodes moved along can still have their old places, so the list may be out of tree order.
        let previous = sheets
            .iter()
            .rposition(|existing| is_owned_before(existing, owner_node));
        sheets.insert(previous.map_or(0, |index| index + 1), entry);
    }
    synchronize_css_connected_font_order(main_thread, source, sheet);
    let following = following_sheet(source, sheet);
    sheet_input::record_stylesheet_attached(main_thread, sheet, source, following.as_deref());
    invalidate_rule_cache_after_style_sheet_change(source, sheet);
}

/// Removes `sheet`, the associated CSS style sheet of a style element, from the list that holds it. Where the style
/// engine compiled the sheet for itself alone, it leaves the sheet in the engine for the sheet that replaces it to
/// take over, and answers the scope, which records its detachment if no sheet does.
pub(crate) fn style_element_remove_sheet(
    main_thread: &mut MainThread<'_>,
    sheet: &NativeStyleSheet,
) -> Option<NodeRef> {
    let defer = sheet.engine.engine_sheet_id.get() != 0 && !sheet.shares_compiled_style_sheet();
    let scope = single_owner(sheet);
    let record = if defer { RecordInEngine::No } else { RecordInEngine::Yes };
    remove_a_css_style_sheet(main_thread, scope, sheet, record);
    defer.then_some(scope)
}

/// Adds `sheet`, the new associated CSS style sheet of the style element `element`, to its list. It takes over the
/// style engine's program of `replaced` where that is some, see [`style_element_remove_sheet`].
pub(crate) fn style_element_add_sheet(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    sheet: &NativeStyleSheet,
    replaced: Option<&NativeStyleSheet>,
) {
    let record = if replaced.is_some() {
        RecordInEngine::No
    } else {
        RecordInEngine::Yes
    };
    initialize_a_css_style_sheet(main_thread, element, ScopeSheet::new(sheet), false, true, record);
    let Some(replaced) = replaced else {
        return;
    };
    sheet.engine.engine_sheet_id.set(replaced.engine.engine_sheet_id.take());
    sheet.engine.occurrence_id.set(replaced.occurrence_id());
    sheet_input::record_rules_replaced(main_thread, sheet);
    sheet_input::evaluate_media_queries(main_thread, sheet, element.document());
    sheet_input::record_stylesheet_conditions_in_scope(main_thread, sheet, single_owner(sheet));
}

/// Calls `callback` with the sheet at `index` of the list of document or shadow root CSS style sheets of `scope`.
pub fn with_list_sheet_at<R>(
    cx: impl OnMainThread,
    scope: &NodeCell,
    index: usize,
    callback: impl FnOnce(&NativeStyleSheet) -> R,
) -> Option<R> {
    let data = field_of(crate::dom::bindings::node(cx, scope)).get()?;
    let sheet = data.sheets.borrow().get(index).cloned();
    sheet.map(|sheet| callback(&sheet))
}

pub fn list_length(cx: impl OnMainThread, scope: &NodeCell) -> usize {
    field_of(crate::dom::bindings::node(cx, scope))
        .get()
        .map_or(0, |data| data.sheets.borrow().len())
}

/// https://drafts.csswg.org/cssom/#preferred-css-style-sheet-set-name
pub(crate) fn preferred_css_style_sheet_set_name(scope: NodeRef) -> Option<ak::Utf16String> {
    field_of(scope)
        .get()?
        .preferred_css_style_sheet_set_name
        .borrow()
        .clone()
}

/// https://drafts.csswg.org/cssom/#preferred-css-style-sheet-set-name
pub(crate) fn set_preferred_css_style_sheet_set_name(scope: NodeRef, name: Option<ak::Utf16String>) {
    *data_of(scope).preferred_css_style_sheet_set_name.borrow_mut() = name;
}

/// The number of the CSS style sheets of `document`, without those of its shadow trees.
///
/// # Safety
///
/// The document must be live, and the call made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_css_number_of_style_sheets(document: &NodeCell) -> usize {
    // SAFETY: Guaranteed by the caller.
    list_length(unsafe { crate::dom::bindings::OnMainThreadByContract::new() }, document)
}

/// Replaces the rules of the view transition sheet of `document` with those `text` is the text of.
/// https://drafts.csswg.org/css-view-transitions-1/#document-dynamic-view-transition-style-sheet
pub fn replace_view_transition_sheet_rules(cx: impl OnMainThread, document: &NodeCell, text: &ak::Utf16String) {
    let document = crate::dom::bindings::node(cx, document);
    let sheet = data_of(document)
        .view_transition_sheet
        .borrow()
        .as_ref()
        .map(|sheet| sheet.0.clone())
        .expect("the document has a view transition sheet");
    let random_function_index = RandomFunctionIndex::default();
    let parse_context = ParseContext {
        random_function_index: Some(&random_function_index),
        ..ParseContext::default()
    };
    let rules = NativeRuleList::from_parsed(parse_shared_stylesheet(text.as_units().into(), Some(&parse_context)));
    sheet.rules().cssom_replace(&rules);
    sheet_input::rules_replaced(cx, &sheet);
}

/// Gives `document` its view transition sheet, empty at first, unless it has one. The sheet cascades in the user agent
/// origin, after the user agent sheets.
/// https://drafts.csswg.org/css-view-transitions-1/#document-dynamic-view-transition-style-sheet
pub fn ensure_dynamic_view_transition_style_sheet(cx: impl OnMainThread, document: &NodeCell) {
    let main_thread = &mut MayRunScript::of(cx);
    sheet_input::flush_deferred_style_change_event(main_thread, crate::dom::bindings::node(cx, document));
    let document = crate::dom::bindings::node(cx, document);
    let data = field_of(document).ensure();
    if data.view_transition_sheet.borrow().is_some() {
        return;
    }
    let rules = NativeRuleList::new(Vec::new(), None);
    let sheet = ScopeSheet::create(None, rules, MediaList::default(), StyleSheetSource::default());
    *data.view_transition_sheet.borrow_mut() = Some(sheet.clone());
    // NB: The document owns the sheet, so that a change to its rules reaches the document.
    sheet_input::add_owner(main_thread, &sheet, document);
    sheet_input::record_view_transition_sheet_attached(main_thread, &sheet, document);
}

/// Parses `text` and adds the sheet to the injected sheets of `document` with `origin`. Returns the handle that removes
/// it, which no other sheet of the process has.
pub fn add_injected_sheet(
    cx: impl OnMainThread,
    document: &NodeCell,
    text: ak::Utf16String,
    origin: FfiInjectedOrigin,
) -> u64 {
    let main_thread = &mut MayRunScript::of(cx);
    sheet_input::flush_deferred_style_change_event(main_thread, crate::dom::bindings::node(cx, document));
    let document = crate::dom::bindings::node(cx, document);
    let rules = parse_the_rules_of_a_style_sheet(Some(document), text.as_units().into(), false);
    let sheet = ScopeSheet::create(Some(document), rules, MediaList::default(), StyleSheetSource::default());
    let identity = sheet.identity();
    if origin == FfiInjectedOrigin::User {
        sheet.set_flag(NativeStyleSheetFlag::Injected, true);
        data_of(document)
            .injected
            .borrow_mut()
            .push(InjectedSheet { origin, text, sheet });
        injected_user_sheets_did_change(main_thread, document);
        return identity;
    }
    inject_author_sheet(main_thread, document, text, sheet);
    identity
}

/// Adds `sheet`, whose text is `text`, as the last author sheet of `scope`.
fn inject_author_sheet(main_thread: &mut MayRunScript<'_>, scope: NodeRef, text: ak::Utf16String, sheet: ScopeSheet) {
    sheet.set_flag(NativeStyleSheetFlag::Injected, true);
    data_of(scope).injected.borrow_mut().push(InjectedSheet {
        origin: FfiInjectedOrigin::Author,
        text,
        sheet: sheet.clone(),
    });
    // NB: These are the steps of adding a sheet to the list of document or shadow root CSS style sheets, without the
    //     list. As the last injected author sheet, the sheet follows every other author sheet of the scope.
    let document = scope.document();
    sheet_input::add_owner(main_thread, &sheet, scope);
    synchronize_css_connected_font_order(main_thread, scope, &sheet);
    sheet_input::record_stylesheet_attached(main_thread, &sheet, scope, None);
    sheet_input::evaluate_media_queries(main_thread, &sheet, document);
    sheet_input::record_stylesheet_conditions_in_scope(main_thread, &sheet, scope);
    invalidate_rule_cache_after_style_sheet_change(scope, &sheet);
}

/// Has `edit` edit the sheet that holds the rules DevTools adds to the document or shadow root around `element`, which the
/// first call makes.
pub fn with_inspector_sheet<R>(
    cx: impl OnMainThread,
    element: NodeRef,
    edit: impl FnOnce(&NativeStyleSheet) -> R,
) -> R {
    let main_thread = &mut MayRunScript::of(cx);
    let scope = style_scope_of(element);
    let existing = data_of(scope)
        .injected
        .borrow()
        .iter()
        .find(|injected| injected.sheet.flag(NativeStyleSheetFlag::Inspector))
        .map(|injected| injected.sheet.clone());
    let sheet = existing.unwrap_or_else(|| {
        sheet_input::flush_deferred_style_change_event(main_thread, scope.document());
        let rules = NativeRuleList::new(Vec::new(), None);
        let sheet = ScopeSheet::create(
            Some(scope.document()),
            rules,
            MediaList::default(),
            StyleSheetSource::default(),
        );
        sheet.set_flag(NativeStyleSheetFlag::Inspector, true);
        inject_author_sheet(main_thread, scope, ak::Utf16String::default(), sheet.clone());
        sheet
    });
    edit(&sheet)
}

/// Removes the injected sheet of `document` with `handle`, and returns whether there was one.
pub fn remove_injected_sheet(cx: impl OnMainThread, document: &NodeCell, handle: u64) -> bool {
    let main_thread = &mut MayRunScript::of(cx);
    sheet_input::flush_deferred_style_change_event(main_thread, crate::dom::bindings::node(cx, document));
    remove_first_injected_sheet(main_thread, crate::dom::bindings::node(cx, document), |injected| {
        injected.sheet.identity() == handle
    })
}

/// Removes every injected sheet of `document` that was added with `text` and `origin`, and returns whether there was
/// one.
pub fn remove_injected_sheets(
    cx: impl OnMainThread,
    document: &NodeCell,
    text: &ak::Utf16String,
    origin: FfiInjectedOrigin,
) -> bool {
    let main_thread = &mut MayRunScript::of(cx);
    sheet_input::flush_deferred_style_change_event(main_thread, crate::dom::bindings::node(cx, document));
    let document = crate::dom::bindings::node(cx, document);
    let mut any = false;
    while remove_first_injected_sheet(main_thread, document, |injected| {
        injected.origin == origin && injected.text == *text && !injected.sheet.flag(NativeStyleSheetFlag::Inspector)
    }) {
        any = true;
    }
    any
}

fn remove_first_injected_sheet(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    matches: impl Fn(&InjectedSheet) -> bool,
) -> bool {
    let Some(data) = field_of(document).get() else {
        return false;
    };
    let injected = {
        let mut injected = data.injected.borrow_mut();
        let Some(index) = injected.iter().position(matches) else {
            return false;
        };
        injected.remove(index)
    };
    if injected.origin == FfiInjectedOrigin::User {
        injected_user_sheets_did_change(main_thread, document);
        return true;
    }
    let sheet = &*injected.sheet;
    sheet_input::remove_owner(main_thread, sheet, document);
    synchronize_css_connected_font_order(main_thread, document, sheet);
    sheet_input::record_stylesheet_detached(main_thread, sheet, document);
    invalidate_rule_cache_after_style_sheet_change(document, sheet);
    true
}

fn injected_user_sheets_did_change(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    // NB: As with a new user style sheet, the style engine takes the change in when the document's user-agent and user
    //     sheets are recorded, which happens now if the engine tracks the document yet.
    let version = &data_of(document).injected_user_sheets_version;
    version.set(version.get() + 1);
    invalidate_style_cache(document);
    invalidate_counter_style_cache(document);
    if document.document_core().style_engine_host().is_some() {
        record_non_author_sheets(main_thread, document);
    }
}

/// As for [`add_injected_sheet`], where `text` is a raw string that the call takes over.
///
/// # Safety
///
/// The document must be live, and the call made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_css_add_injected_style_sheet(
    document: &NodeCell,
    text: usize,
    origin: FfiInjectedOrigin,
) -> u64 {
    // SAFETY: Guaranteed by the caller.
    let (cx, text) = unsafe {
        (
            crate::dom::bindings::OnMainThreadByContract::new(),
            ak::Utf16String::from_raw_owned(text),
        )
    };
    add_injected_sheet(cx, document, text, origin)
}

/// # Safety
///
/// As for [`rust_css_add_injected_style_sheet`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_css_remove_injected_style_sheet(document: &NodeCell, handle: u64) -> bool {
    // SAFETY: Guaranteed by the caller.
    let cx = unsafe { crate::dom::bindings::OnMainThreadByContract::new() };
    remove_injected_sheet(cx, document, handle)
}

/// Keep the adopted sheets in the order of the main world's array. An append adds one entry to the
/// list we already hold. For other changes ask for the new contents of the array.
pub fn adopted_sheets_changed(
    cx: impl OnMainThread,
    scope: &NodeCell,
    appended: Option<&NativeStyleSheet>,
    for_each_sheet: impl FnOnce(&mut dyn FnMut(&NativeStyleSheet)),
) {
    let scope = crate::dom::bindings::node(cx, scope);
    {
        let mut adopted = data_of(scope).adopted.borrow_mut();
        if let Some(sheet) = appended {
            adopted.push(sheet.retained());
        } else {
            adopted.clear();
            for_each_sheet(&mut |sheet| adopted.push(sheet.retained()));
        }
    }
    // The indexed algorithms run before the backing list changes. Font matching needs the resulting sheet order.
    if scope.is_document() {
        sheet_input::sheet_fonts_of_document(&mut MainThread::of(cx), scope, FfiSheetFontsChange::ConnectedFontOrder);
    }
}

fn adopted_style_sheets_field_of(scope: &NodeRef) -> &WrappableMember {
    match scope.shadow_root_core() {
        Some(core) => core.adopted_style_sheets(),
        None => scope.document_core().adopted_style_sheets(),
    }
}

pub fn adopted_style_sheets(cx: impl OnMainThread, scope: &NodeCell) -> Option<NonNull<c_void>> {
    let scope = crate::dom::bindings::node(cx, scope);
    adopted_style_sheets_field_of(&scope).get()
}

pub fn set_adopted_style_sheets(cx: impl OnMainThread, scope: &NodeCell, adopted_style_sheets: NonNull<c_void>) {
    let scope = crate::dom::bindings::node(cx, scope);
    adopted_style_sheets_field_of(&scope).set(adopted_style_sheets);
}

/// `sheet` was adopted into `scope`, where it cascades before `before`, or after every adopted sheet.
pub fn adopted_sheet_attached(
    cx: impl OnMainThread,
    scope: &NodeCell,
    sheet: &NativeStyleSheet,
    before: Option<&NativeStyleSheet>,
) {
    let main_thread = &mut MainThread::of(cx);
    let scope = crate::dom::bindings::node(cx, scope);
    // The injected author sheets of a scope cascade after its adopted sheets.
    let following = match before {
        Some(before) => Some(before.retained()),
        None => field_of(scope).get().and_then(first_injected_author_sheet),
    };
    sheet_input::record_stylesheet_attached(main_thread, sheet, scope, following.as_deref());
    invalidate_style_after_adopting_style_sheet(main_thread, scope, sheet);
}

fn invalidate_style_after_adopting_style_sheet(
    main_thread: &mut MainThread<'_>,
    scope: NodeRef,
    sheet: &NativeStyleSheet,
) {
    sheet_input::add_owner(main_thread, sheet, scope);
    // record_stylesheet_attached() already evaluated constructed sheets. A shadow root's list can also contain a
    // non-constructed sheet put there via Object.defineProperty().
    if !sheet.flag(NativeStyleSheetFlag::Constructed) {
        sheet_input::evaluate_media_queries(main_thread, sheet, scope.document());
    }
    invalidate_rule_cache_after_style_sheet_change(scope, sheet);
}

/// `sheet` left the adopted sheets of `scope`.
pub fn adopted_sheet_detached(cx: impl OnMainThread, scope: &NodeCell, sheet: &NativeStyleSheet) {
    let main_thread = &mut MainThread::of(cx);
    let scope = crate::dom::bindings::node(cx, scope);
    sheet_input::record_stylesheet_detached(main_thread, sheet, scope);
    sheet_input::remove_owner(main_thread, sheet, scope);
    invalidate_rule_cache_after_style_sheet_change(scope, sheet);
}

/// The adopted and injected sheets of `shadow_root`, as it is adopted into another document, leave the engine of its old
/// document (`attach` false) or join that of its new one.
pub(crate) fn shadow_root_sheets_without_owner_node_moved(
    main_thread: &mut MainThread<'_>,
    shadow_root: NodeRef,
    attach: bool,
) {
    let Some(data) = field_of(shadow_root).get() else {
        return;
    };
    let mut move_sheet = |sheet: &NativeStyleSheet| {
        if attach {
            sheet_input::record_stylesheet_attached(main_thread, sheet, shadow_root, None);
            invalidate_style_after_adopting_style_sheet(main_thread, shadow_root, sheet);
        } else {
            sheet_input::record_stylesheet_detached(main_thread, sheet, shadow_root);
        }
    };
    for_each_in(&data.adopted, live, &mut move_sheet);
    for_each_in(&data.injected, |injected| Some(&*injected.sheet.0), &mut move_sheet);
}

/// The precedences of the cascade origins of rules that are not cascaded: user agent, then user, then author.
const USER_AGENT_ORIGIN: u8 = 0;
const USER_ORIGIN: u8 = 1;
const AUTHOR_ORIGIN: u8 = 2;

pub(super) fn has_flag(scope: NodeRef, flag: u16) -> bool {
    flags_of(scope).get() & flag != 0
}

pub(super) fn set_flag(scope: NodeRef, flag: u16, value: bool) {
    let flags = flags_of(scope);
    flags.set(if value { flags.get() | flag } else { flags.get() & !flag });
}

/// The tree scope of a document.
const DOCUMENT_TREE_SCOPE: u32 = 0;

/// The scope a document or shadow root is numbered in the style engine of its document.
pub(super) fn style_engine_tree_scope(scope: NodeRef) -> u32 {
    if !scope.is_shadow_root() {
        return DOCUMENT_TREE_SCOPE;
    }
    sheet_input::tree_scope_of(sheet_input::host_of(scope.document()), scope).0
}

fn has_active_author_sheets(scope: NodeRef) -> bool {
    let mut has_active_author_sheets = false;
    for_each_sheet(scope, FfiScopeSheets::Active, &mut |_| has_active_author_sheets = true);
    has_active_author_sheets
}

fn add_rules_from_sheet(cache: &mut StyleRuleCache, sheet: &NativeStyleSheet, origin: u8) {
    let base_url = sheet_input::style_resource_base_url(sheet, None);
    cache.add_rules_from_sheet(
        sheet,
        origin,
        base_url.as_bytes(),
        sheet.flag(NativeStyleSheetFlag::OriginClean),
    );
}

/// What the rules of `sheet`, a constructed or user agent sheet, define, collected once for every scope that takes it.
fn rule_cache_of_sheet(sheet: &NativeStyleSheet) -> &StyleRuleCache {
    if sheet.engine.rule_cache.get().is_null() {
        let mut cache = Box::<StyleRuleCache>::default();
        // NB: Only a constructed sheet and a user-agent sheet are asked for this.
        let origin = if sheet.constructed() {
            AUTHOR_ORIGIN
        } else {
            USER_AGENT_ORIGIN
        };
        add_rules_from_sheet(&mut cache, sheet, origin);
        sheet.engine.rule_cache.set(Box::into_raw(cache));
    }
    // SAFETY: The sheet owns the cache, which lives until the sheet drops it.
    unsafe { &*sheet.engine.rule_cache.get() }
}

fn add_rules_to_rule_cache(scope: NodeRef, cache: &mut StyleRuleCache, origin: u8) {
    let mut add = |sheet: &NativeStyleSheet| {
        if !sheet.media_matches() {
            return;
        }
        // OPTIMIZATION: A constructed sheet may be adopted by many shadow roots, and a user-agent sheet is one for every
        //               document of the process. What it defines is collected once, on the sheet, and every scope that
        //               takes it takes that in.
        // NB: This holds for a user-agent sheet because no @media in one holds what this collects.
        if sheet.constructed() || origin == USER_AGENT_ORIGIN {
            cache.add_rules_from_cache(rule_cache_of_sheet(sheet));
        } else {
            add_rules_from_sheet(cache, sheet, origin);
        }
    };
    match origin {
        USER_AGENT_ORIGIN => non_author_sheets(scope.document(), NonAuthorOrigin::UserAgent, &mut add),
        USER_ORIGIN => non_author_sheets(scope.document(), NonAuthorOrigin::User, &mut add),
        _ => for_each_sheet(scope, FfiScopeSheets::Active, &mut add),
    }
}

fn build_rule_cache(main_thread: &mut MainThread<'_>, scope: NodeRef) {
    let data = field_of(scope).get();
    let has_rule_cache = data.is_some_and(|data| with_cell(&data.rule_cache, |cache| cache.is_some()));
    // OPTIMIZATION: A shadow root's scope holds only its own sheets, so one with no active sheet defines no rule, and
    //               has nothing to publish where it never published anything. That spares a rule cache for every shadow
    //               root without sheets, such as the user-agent shadow tree of each form control. The scope answers
    //               with no rule cache until a sheet change invalidates it.
    if !has_rule_cache
        && !scope.is_document()
        && !has_flag(scope, STYLE_SCOPE_HAS_PUBLISHED_NAMED_LAYER_ORDER)
        && !has_flag(scope, STYLE_SCOPE_HAS_PUBLISHED_ANIMATION_KEYFRAMES)
        && !data.is_some_and(|data| with_cell(&data.published_position_try_rules, |rules| rules.is_some()))
        && !has_active_author_sheets(scope)
    {
        set_flag(scope, STYLE_SCOPE_HAS_PUBLISHED_RULE_CACHE, true);
        return;
    }

    let data = data_of(scope);
    if !has_rule_cache {
        let mut cache = Box::<StyleRuleCache>::default();
        add_rules_to_rule_cache(scope, &mut cache, AUTHOR_ORIGIN);

        // NB: A shadow root's scope holds only its own sheets. What the user and user-agent sheets define is found
        //     in the document's scope, where every name a shadow root's scope does not define is looked for next.
        if scope.is_document() {
            build_user_sheets_if_needed(scope);

            // A user-agent sheet is a process-wide singleton with no owning document, so nothing that walks a
            // document's own sheets ever evaluates its media rules. Its `@media` answers are still per
            // document - `(scripting)` is - so they are evaluated here, where the rule cache that consumes
            // them is built. Without this the cache is built against whatever state some other document
            // happened to leave behind, and `noscript` keeps the UA sheet's `display: none` only by accident.
            for which in [NonAuthorOrigin::UserAgent, NonAuthorOrigin::User] {
                non_author_sheets(scope, which, &mut |sheet| {
                    sheet_input::evaluate_media_queries(main_thread, sheet, scope);
                });
            }
            add_rules_to_rule_cache(scope, &mut cache, USER_ORIGIN);
            add_rules_to_rule_cache(scope, &mut cache, USER_AGENT_ORIGIN);
            // NB: The dynamic view transition sheet cascades in the user agent origin, after the user agent sheets.
            if let Some(sheet) = data.view_transition_sheet.borrow().as_ref() {
                add_rules_from_sheet(&mut cache, &sheet.0, USER_AGENT_ORIGIN);
            }
        }
        data.rule_cache.set(Some(cache));
    }

    if !has_flag(scope, STYLE_SCOPE_HAS_PUBLISHED_RULE_CACHE) {
        publish_cascade_layer_order(main_thread, scope, None);
        publish_animation_keyframes(scope, data);
        publish_position_try_rules(scope, data);
        set_flag(scope, STYLE_SCOPE_HAS_PUBLISHED_RULE_CACHE, true);
    }
}

/// Calls `read` with what `cell` holds, which it holds again after.
fn with_cell<T, R>(cell: &Cell<Option<T>>, read: impl FnOnce(Option<&T>) -> R) -> R {
    let value = cell.take();
    let result = read(value.as_ref());
    cell.set(value);
    result
}

fn publish_animation_keyframes(scope: NodeRef, data: &StyleScopeData) {
    let host = sheet_input::host_of(scope.document());
    let tree_scope = style_engine_tree_scope(scope);
    let published_before = has_flag(scope, STYLE_SCOPE_HAS_PUBLISHED_ANIMATION_KEYFRAMES);
    let defines_any = with_cell(&data.rule_cache, |cache| {
        super::rule_cache::publish_animation_keyframes(
            cache.expect("the scope has a rule cache"),
            host,
            tree_scope,
            published_before,
        )
    });
    set_flag(scope, STYLE_SCOPE_HAS_PUBLISHED_ANIMATION_KEYFRAMES, defines_any);
}

fn publish_position_try_rules(scope: NodeRef, data: &StyleScopeData) {
    let host = sheet_input::host_of(scope.document());
    let tree_scope = style_engine_tree_scope(scope);
    let previous = data.published_position_try_rules.take();
    let published = with_cell(&data.rule_cache, |cache| {
        super::rule_cache::publish_position_try_rules(
            cache.expect("the scope has a rule cache"),
            host,
            tree_scope,
            previous.as_deref(),
        )
    });
    let Some(published) = published else {
        data.published_position_try_rules.set(previous);
        return;
    };
    data.published_position_try_rules.set(published);
    drop(previous);

    // NB: The position options of a box are made from these rules as it is laid out, so a box whose options they
    //     moved must be laid out again.
    if let Some(host) = host_if_made(scope.document()) {
        crate::layout::layout_changes::set_needs_full_layout_tree_update(host);
    }
}

fn build_rule_cache_if_needed(main_thread: &mut MainThread<'_>, scope: NodeRef) {
    // NB: Only build_rule_cache() sets this, and whatever makes what it built stale clears it.
    if !has_flag(scope, STYLE_SCOPE_HAS_PUBLISHED_RULE_CACHE) {
        build_rule_cache(main_thread, scope);
    }
}

/// Calls `read` with what `scope` holds that is about the program rather than about any element, or none.
pub(super) fn with_rule_cache<R>(
    main_thread: &mut MainThread<'_>,
    scope: NodeRef,
    read: impl FnOnce(Option<&StyleRuleCache>) -> R,
) -> R {
    build_rule_cache_if_needed(main_thread, scope);
    match field_of(scope).get() {
        Some(data) => with_cell(&data.rule_cache, |cache| read(cache.map(|cache| &**cache))),
        None => read(None),
    }
}

pub(super) fn invalidate_style_cache(scope: NodeRef) {
    let document = scope.document();
    document.document_core().note_style_sheet_set_change();
    if let Some(data) = field_of(scope).get() {
        drop(data.rule_cache.take());
    }
    set_flag(scope, STYLE_SCOPE_HAS_PUBLISHED_RULE_CACHE, false);
    // The first style update of a document publishes the rule caches of all of its scopes.
    if let Some(host) = document.document_core().style_engine_host() {
        host.engine_memo().note_sheet_input(document);
    }
    // The registered custom properties cache is built from the document's active stylesheets, so it only needs a
    // rebuild when the document scope's rule set changes.
    if scope.is_document() {
        document.document_core().set_needs_registered_properties_cache_update();
    }
}

/// Invalidates the style cache of the scope of `document` and of every shadow root in it.
pub(super) fn invalidate_style_caches(document: NodeRef) {
    invalidate_style_cache(document);
    for shadow_root in shadow_roots(document) {
        invalidate_style_cache(shadow_root);
    }
}

/// # Safety
///
/// The document must be live, and the call made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_css_invalidate_style_caches(document: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    invalidate_style_caches(unsafe { node(document) });
}

/// https://drafts.csswg.org/css-shadow-1/#tree-scoped-name-global
/// The scope a global tree-scoped name `scope` does not define is looked up in next, if any.
pub(super) fn parent_style_scope(scope: NodeRef) -> Option<NodeRef> {
    if !scope.is_shadow_root() {
        return None;
    }
    let root = scope.host()?.root();
    if root.is_shadow_root() {
        if crate::dom::slots::uses_document_style_sheets(root) {
            return Some(root.document());
        }
        return Some(root);
    }
    // A detached host's node tree is rooted at an ordinary element, which carries no tree-scoped names of its own.
    root.is_document().then_some(root)
}

fn mark_counter_style_cache_for_update(scope: NodeRef) {
    set_flag(scope, STYLE_SCOPE_NEEDS_COUNTER_STYLE_CACHE_UPDATE, true);
    if scope.is_shadow_root() {
        note_counter_style_scope_to_settle(scope.document(), scope);
    } else {
        scope
            .document()
            .document_core()
            .set_counter_style_scopes_need_update(true);
    }
}

/// Marks the shadow roots of `document` whose counter style names pass on to a changed scope. They may have counter
/// styles that extend the ones defined there.
fn mark_scopes_that_inherit_counter_styles(document: NodeRef, is_changed: impl Fn(NodeRef) -> bool) {
    for shadow_root in shadow_roots(document) {
        if core::iter::successors(parent_style_scope(shadow_root), |scope| parent_style_scope(*scope)).any(&is_changed)
        {
            mark_counter_style_cache_for_update(shadow_root);
        }
    }
}

pub(super) fn invalidate_counter_style_cache(scope: NodeRef) {
    mark_counter_style_cache_for_update(scope);
    // Only this style scope and those whose counter style names pass on to it can resolve differently.
    mark_scopes_that_inherit_counter_styles(scope.document(), |ancestor| ancestor == scope);
}

fn counter_styles_of(scope: NodeRef) -> Option<Arc<RegisteredCounterStyles>> {
    field_of(scope)
        .get()
        .and_then(|data| with_cell(&data.counter_styles, |styles| styles.cloned()))
}

fn build_counter_style_cache(main_thread: &mut MainThread<'_>, scope: NodeRef, read: &BegunRead) {
    set_flag(scope, STYLE_SCOPE_IS_DOING_COUNTER_STYLE_CACHE_UPDATE, true);

    // Counter styles can be resolved before any keyframe or function lookup builds the rule cache.
    // Publish this scope's layer order before comparing definitions from different layers.
    build_rule_cache_if_needed(main_thread, scope);

    let is_document = scope.is_document();
    // OPTIMIZATION: A shadow root's scope holds only its own sheets, so one without an active sheet has no rule to
    //               collect.
    let mut rules = (is_document || has_active_author_sheets(scope)).then(CounterStyleRules::default);
    let document = scope.document();
    let host = sheet_input::host_of(document);
    let tree_scope = style_engine_tree_scope(scope);
    fn collect_counter_style_rules(rules: &mut Option<CounterStyleRules>, origin: u8, sheet: &NativeStyleSheet) {
        if sheet.media_matches()
            && let Some(rules) = rules.as_mut()
        {
            rules.add_rules_from_sheet(sheet, origin);
        }
    }

    if is_document {
        non_author_sheets(document, NonAuthorOrigin::User, &mut |sheet| {
            collect_counter_style_rules(&mut rules, USER_ORIGIN, sheet);
        });
    }
    if rules.is_some() {
        for_each_sheet(scope, FfiScopeSheets::Active, &mut |sheet| {
            collect_counter_style_rules(&mut rules, AUTHOR_ORIGIN, sheet);
        });
    }

    // OPTIMIZATION: The predefined counter styles are the same for every document (they all come from Default.css),
    //               and so is what a document that defines no counter style of its own registers. Every new iframe
    //               and SVG image registers them in its first style update, so they are made once.
    let user_agent_counter_styles = crate::render_state::process_style().user_agent_counter_styles();
    let sheets_define_counter_styles = rules.as_ref().is_some_and(|rules| !rules.is_empty());
    set_flag(
        scope,
        STYLE_SCOPE_SHEETS_DEFINE_COUNTER_STYLES,
        sheets_define_counter_styles,
    );
    let registers_only_user_agent_counter_styles = is_document && !sheets_define_counter_styles;
    // OPTIMIZATION: A shadow root's scope registers only the counter styles its own sheets define, and leaves every other
    //               name to the outer scopes, so one whose sheets define none registers nothing. That spares asking the
    //               style engine for the layers of no rules, which waits on it, for every new shadow root, such as the
    //               user-agent shadow tree of each form control.
    let registers_no_counter_styles = !is_document && !sheets_define_counter_styles;
    let previous_counter_styles = counter_styles_of(scope);
    let cached_user_agent_counter_styles = if registers_only_user_agent_counter_styles {
        user_agent_counter_styles
            .lock()
            .expect("the user agent counter styles lock is not poisoned")
            .clone()
    } else {
        None
    };
    let mut counter_styles = None;
    let mut reads_the_viewport = false;
    if cached_user_agent_counter_styles.is_some() {
        counter_styles = cached_user_agent_counter_styles;
    } else if !registers_no_counter_styles {
        // NB: Only the document's style scope registers the predefined counter styles, so that overrides of them are
        //     inherited by shadow roots.
        if is_document {
            non_author_sheets(document, NonAuthorOrigin::UserAgent, &mut |sheet| {
                collect_counter_style_rules(&mut rules, USER_AGENT_ORIGIN, sheet);
            });
        }
        let outer_scopes = parent_style_scope(scope)
            .map(|parent| counter_style_lookup_chain(main_thread, parent, read))
            .unwrap_or_default();
        let outer_scopes: smallvec::SmallVec<[&RegisteredCounterStyles; 4]> =
            outer_scopes.iter().map(|styles| &**styles).collect();
        let rules = rules
            .as_ref()
            .expect("a scope that registers counter styles collects rules");
        let length_context = FfiLengthResolutionContext {
            resolved_viewport_relative_length: &raw mut reads_the_viewport,
            ..crate::css::style_compute::length_context_of_document(main_thread, document)
        };
        counter_styles = crate::css::counter_style::resolve_counter_styles(
            rules,
            host,
            read,
            tree_scope,
            is_document,
            &outer_scopes,
            previous_counter_styles.as_ref(),
            &length_context,
        );
        if registers_only_user_agent_counter_styles {
            *user_agent_counter_styles
                .lock()
                .expect("the user agent counter styles lock is not poisoned") = counter_styles.clone();
        }
    }

    set_flag(scope, STYLE_SCOPE_COUNTER_STYLES_READ_THE_VIEWPORT, reads_the_viewport);

    // NB: A scope that registers nothing resolves every name in the outer scopes, which may have changed, as they are what
    //     rebuilds it then, so it takes a new identity every time but the first, before which no style can have read
    //     its environment.
    let outer_scopes_may_have_changed =
        registers_no_counter_styles && has_flag(scope, STYLE_SCOPE_HAS_BUILT_COUNTER_STYLE_CACHE);
    set_flag(scope, STYLE_SCOPE_HAS_BUILT_COUNTER_STYLE_CACHE, true);
    let counter_styles_moved = match (&counter_styles, &previous_counter_styles) {
        (Some(styles), Some(previous)) => !Arc::ptr_eq(styles, previous),
        (styles, previous) => styles.is_some() != previous.is_some(),
    };
    if counter_styles_moved || outer_scopes_may_have_changed {
        let identity = host.sheet_inputs().next_counter_style_environment_identity();
        data_of(scope).counter_style_environment_identity.set(identity);
        // The style engine names the same registry on every record it computes against it.
        host.queue_change(crate::render_state::ArenaChange::Style(
            super::boundary::StyleChange::SetCounterStyleEnvironmentIdentity {
                tree_scope: super::tree::TreeScopeID(tree_scope),
                identity,
            },
        ));
    }
    if counter_styles.is_some() || previous_counter_styles.is_some() {
        drop(previous_counter_styles);
        data_of(scope).counter_styles.set(counter_styles);
    }

    set_flag(scope, STYLE_SCOPE_IS_DOING_COUNTER_STYLE_CACHE_UPDATE, false);
    set_flag(scope, STYLE_SCOPE_NEEDS_COUNTER_STYLE_CACHE_UPDATE, false);
}

fn build_counter_style_cache_if_needed(main_thread: &mut MainThread<'_>, scope: NodeRef, read: &BegunRead) {
    if has_flag(scope, STYLE_SCOPE_NEEDS_COUNTER_STYLE_CACHE_UPDATE)
        && !has_flag(scope, STYLE_SCOPE_IS_DOING_COUNTER_STYLE_CACHE_UPDATE)
    {
        build_counter_style_cache(main_thread, scope, read);
    }
}

fn counter_style_environment_identity(main_thread: &mut MainThread<'_>, scope: NodeRef, read: &BegunRead) -> u64 {
    build_counter_style_cache_if_needed(main_thread, scope, read);
    // NB: This is asked for whenever a style that depends on the counter style environment is published, which is
    //     what the layout tree build and the generated content counter style comparison resolve counter styles
    //     for, against the published registry.
    if !has_flag(scope, STYLE_SCOPE_IS_DOING_COUNTER_STYLE_CACHE_UPDATE) {
        publish_counter_style_lookup_chain(main_thread, scope, read);
    }
    field_of(scope)
        .get()
        .map_or(0, |data| data.counter_style_environment_identity.get())
}

/// The counter styles of every scope a counter style name used in `scope` is looked up in, nearest first.
fn counter_style_lookup_chain(
    main_thread: &mut MainThread<'_>,
    scope: NodeRef,
    read: &BegunRead,
) -> smallvec::SmallVec<[Arc<RegisteredCounterStyles>; 4]> {
    let mut chain = smallvec::SmallVec::new();
    let mut scope = Some(scope);
    while let Some(current) = scope {
        build_counter_style_cache_if_needed(main_thread, current, read);
        if let Some(counter_styles) = counter_styles_of(current) {
            chain.push(counter_styles);
        }
        scope = parent_style_scope(current);
    }
    chain
}

// Settles every scope a counter style name used in `scope` may be looked up in, and publishes what each registers to
// the layout node arena, so that the arena answers every lookup the way counter_style_lookup_chain() does.
// The caller has already built the starting scope's counter styles.
fn publish_counter_style_lookup_chain(main_thread: &mut MainThread<'_>, mut scope: NodeRef, read: &BegunRead) {
    loop {
        let parent = parent_style_scope(scope);
        publish_counter_styles_if_changed(scope, parent.map(style_engine_tree_scope));
        let Some(parent) = parent else {
            break;
        };
        scope = parent;
        build_counter_style_cache_if_needed(main_thread, scope, read);
    }
}

/// What the layout node arena last received of the counter styles of a scope.
#[derive(Clone, Copy, PartialEq, Eq)]
struct PublishedCounterStyles {
    environment_identity: u64,
    parent_tree_scope: Option<u32>,
}

impl PublishedCounterStyles {
    /// What `scope` published last, if it published any.
    fn of(scope: NodeRef) -> Option<Self> {
        if !has_flag(scope, STYLE_SCOPE_HAS_PUBLISHED_COUNTER_STYLE_ENVIRONMENT) {
            return None;
        }
        let data = field_of(scope).get();
        let has_parent = has_flag(scope, STYLE_SCOPE_HAS_PUBLISHED_PARENT_COUNTER_STYLE_SCOPE);
        Some(Self {
            environment_identity: data.map_or(0, |data| data.published_counter_style_environment_identity.get()),
            parent_tree_scope: has_parent.then(|| {
                data.map_or(DOCUMENT_TREE_SCOPE, |data| {
                    data.published_parent_counter_style_scope.get()
                })
            }),
        })
    }

    /// Has `scope` keep that it published these.
    fn store(self, scope: NodeRef) {
        set_flag(scope, STYLE_SCOPE_HAS_PUBLISHED_COUNTER_STYLE_ENVIRONMENT, true);
        set_flag(
            scope,
            STYLE_SCOPE_HAS_PUBLISHED_PARENT_COUNTER_STYLE_SCOPE,
            self.parent_tree_scope.is_some(),
        );
        // OPTIMIZATION: A shadow root in the document tree that has no sheets, like each one of a use element, needs no
        //               data for this: of() answers the same without.
        if Self::of(scope) == Some(self) {
            return;
        }
        let data = data_of(scope);
        data.published_counter_style_environment_identity
            .set(self.environment_identity);
        data.published_parent_counter_style_scope
            .set(self.parent_tree_scope.unwrap_or(DOCUMENT_TREE_SCOPE));
    }
}

fn publish_counter_styles_if_changed(scope: NodeRef, parent_tree_scope: Option<u32>) {
    let to_publish = PublishedCounterStyles {
        environment_identity: field_of(scope)
            .get()
            .map_or(0, |data| data.counter_style_environment_identity.get()),
        parent_tree_scope,
    };
    if PublishedCounterStyles::of(scope) == Some(to_publish) {
        return;
    }

    let host = host_of(scope.document());
    crate::css::counter_representation::publish_counter_styles(
        host,
        style_engine_tree_scope(scope),
        parent_tree_scope,
        counter_styles_of(scope),
    );
    to_publish.store(scope);
}

/// Whether a counter style of a scope of `document` reads the viewport.
pub(crate) fn counter_styles_read_the_viewport(document: NodeRef) -> bool {
    std::iter::once(document)
        .chain(shadow_roots(document))
        .any(|scope| has_flag(scope, STYLE_SCOPE_COUNTER_STYLES_READ_THE_VIEWPORT))
}

/// Has the scopes of `document` whose counter styles read the viewport, which moved, resolve them again.
pub(super) fn invalidate_counter_styles_that_read_the_viewport(document: NodeRef) {
    let reads_the_viewport = |scope| has_flag(scope, STYLE_SCOPE_COUNTER_STYLES_READ_THE_VIEWPORT);
    let mut any_scope_reads_the_viewport = false;
    let mut mark_reader = |scope| {
        if reads_the_viewport(scope) {
            mark_counter_style_cache_for_update(scope);
            any_scope_reads_the_viewport = true;
        }
    };
    mark_reader(document);
    shadow_roots(document).for_each(&mut mark_reader);
    if any_scope_reads_the_viewport {
        mark_scopes_that_inherit_counter_styles(document, reads_the_viewport);
    }
}

/// What the scope of a shadow root published to the style engine of a document that the root left.
struct DepartedScope {
    tree_scope: u32,
    has_animation_keyframes: bool,
    has_position_try_rules: bool,
}

/// Has the engine of `document`, which `shadow_root` leaves, give up what the scope of the root published before the
/// next style update. The scope publishes again in the document the root joins, if it joins one.
///
/// NB: The root may be leaving as it is finalized, which must not reach into the engine.
pub(crate) fn shadow_root_left_document(document: NodeRef, shadow_root: NodeRef) {
    set_flag(shadow_root, STYLE_SCOPE_HAS_PUBLISHED_RULE_CACHE, false);
    let has_position_try_rules = field_of(shadow_root)
        .get()
        .and_then(|data| data.published_position_try_rules.take())
        .is_some();
    let has_animation_keyframes = has_flag(shadow_root, STYLE_SCOPE_HAS_PUBLISHED_ANIMATION_KEYFRAMES);
    set_flag(shadow_root, STYLE_SCOPE_HAS_PUBLISHED_ANIMATION_KEYFRAMES, false);
    if !has_animation_keyframes && !has_position_try_rules {
        return;
    }
    // NB: A root that published anything has its number.
    let tree_scope = shadow_root
        .document_fragment_core()
        .map_or(0, |core| core.style_engine_tree_scope().0);
    data_of(document).departed_scopes.borrow_mut().push(DepartedScope {
        tree_scope,
        has_animation_keyframes,
        has_position_try_rules,
    });
}

/// Brings what the style engine holds of the rule caches of the scopes of `document` up to date, for a style update to
/// look up `@keyframes` in, and for layout to look up `@position-try` in. Gives up what the shadow roots that left
/// published, and builds the rule cache of every scope.
pub(super) fn publish_rule_caches_of_document(main_thread: &mut MainThread<'_>, document: NodeRef) {
    let data = data_of(document);
    sheet_input::host_of(document).engine_memo().has_sheet_input.set(false);
    // OPTIMIZATION: Only a change of the style sheet set invalidates a rule cache, and a shadow root that leaves changes
    //               it too.
    // NB: The generation is read before the walk, so that a change the walk itself makes walks again next time.
    let generation = Some(document.document_core().style_sheet_set_generation());
    if data.rule_caches_published_generation.replace(generation) == generation {
        return;
    }
    let host = sheet_input::host_of(document);
    for departed in data.departed_scopes.take() {
        if departed.has_animation_keyframes {
            give_up_animation_keyframes(host, departed.tree_scope);
        }
        if departed.has_position_try_rules {
            give_up_position_try_rules(host, departed.tree_scope);
        }
    }
    build_rule_cache_if_needed(main_thread, document);
    shadow_roots(document).for_each(|shadow_root| build_rule_cache_if_needed(main_thread, shadow_root));
}

/// Has `shadow_root` settle its counter style registry in the next style update of `document`.
pub(crate) fn note_counter_style_scope_to_settle(document: NodeRef, shadow_root: NodeRef) {
    document.document_core().set_counter_style_scopes_need_update(true);
    document_shadow_roots::append(document, ShadowRootList::WithCounterStylesToSettle, shadow_root);
}

/// Settles the counter style registry of the style scope of `document` and of each shadow root noted since the last
/// style update, publishing the registry of each scope where it, or the scope its names pass on to, changed.
pub(super) fn settle_counter_style_scopes(main_thread: &mut MainThread<'_>, document: NodeRef, read: &BegunRead) {
    if !document.document_core().counter_style_scopes_need_update() {
        return;
    }
    counter_style_environment_identity(main_thread, document, read);
    while let Some(shadow_root) = document_shadow_roots::first(document, ShadowRootList::WithCounterStylesToSettle) {
        document_shadow_roots::remove(document, ShadowRootList::WithCounterStylesToSettle, shadow_root);
        counter_style_environment_identity(main_thread, shadow_root, read);
    }
    document.document_core().set_counter_style_scopes_need_update(false);
}

/// Whether the marker text of a list item in `scope` whose `list-style-type` is `list_style_type` differs between
/// counter values.
pub(crate) fn list_style_type_depends_on_counter_value(
    main_thread: &mut MainThread<'_>,
    scope: NodeRef,
    read: &BegunRead,
    list_style_type: &crate::css::style_value::StyleValueData,
) -> bool {
    let chain = counter_style_lookup_chain(main_thread, scope, read);
    let scopes: smallvec::SmallVec<[&RegisteredCounterStyles; 4]> = chain.iter().map(|styles| &**styles).collect();
    crate::css::counter_representation::list_style_type_depends_on_counter_value(list_style_type, &scopes)
}
