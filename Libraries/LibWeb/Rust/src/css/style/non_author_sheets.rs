/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The user-agent and user sheets of a document, and which of them it records with its style engine.

use super::boundary::StyleChange;
use super::pipeline::rule_store::SheetID;
use super::scope_sheets::{
    FfiScopeSheets, STYLE_SCOPE_NEEDS_MATHML_SHEET, STYLE_SCOPE_NEEDS_SVG_SHEET,
    STYLE_SCOPE_USER_STYLE_SHEET_NEEDS_UPDATE, ScopeSheet, field_of, flags_of, for_each_sheet, has_flag,
    invalidate_counter_style_cache, invalidate_style_cache, invalidate_style_caches, set_flag,
};
use super::sheet_input::{self, host_of};
use super::sheet_parsing::parse_the_rules_of_a_style_sheet;
use super::tree::TreeScopeID;
use crate::css::cascaded_properties::CascadeOrigin;
use crate::css::media_list::MediaList;
use crate::css::parser::syntax_parser::preparsed_user_agent_rules;
use crate::css::selector_parser::{SelectorParsingMode, SelectorType, StyleNestingParent, parse_selector_list};
use crate::css::selector_serialization::serialize_a_group_of_selectors;
use crate::css::static_data::UserAgentStyleSheetKind;
use crate::css::style_sheet::{NativeStyleSheet, StyleSheetSource};
use crate::dom::content_blocker;
use crate::dom::element::as_element;
use crate::dom::node::NodeCell;
use crate::dom::node_ref::NodeRef;
use crate::html::window::WindowCore;
use crate::namespace;
use crate::render_state::{ArenaChange, DocumentHost};
use crate::stage::MainThread;
use crate::stage::MayRunScript;
use ak::{Utf16String, Utf16StringBuilder};
use libgc_api::Trace;
use std::cell::{Cell, OnceCell, RefCell};
use std::ffi::c_void;
use std::mem::ManuallyDrop;

/// What the user style sheets of a document are made of.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
#[expect(dead_code, reason = "C++ makes the values")]
pub enum FfiUserStyleSource {
    /// The style sheet of the user.
    UserStyleSheet,
    /// A selector of elements to hide for the sake of site compatibility.
    SelectorToHide,
}

unsafe extern "C" {
    // None of these runs script, or updates style or layout.
    /// Calls `callback` with `context` and each source of the user style sheets of `document`: which one it is, and its
    /// text, a raw string whose reference the callback takes over.
    fn web_css_for_each_user_style_source(
        document: &NodeCell,
        context: *mut c_void,
        callback: unsafe extern "C" fn(*mut c_void, FfiUserStyleSource, usize),
    );
}

thread_local! {
    /// The sheet of each UserAgentStyleSheetKind, made when it is first needed. They are never dropped, as what they hold
    /// may be gone by the time the thread exits.
    static USER_AGENT_SHEETS: [OnceCell<ManuallyDrop<ScopeSheet>>; 4] = const { [const { OnceCell::new() }; 4] };
}

/// One of the user agent style sheets, which are parsed as LibWeb is built. All documents share it.
pub(crate) fn user_agent_sheet(kind: UserAgentStyleSheetKind) -> ScopeSheet {
    USER_AGENT_SHEETS.with(|sheets| {
        ScopeSheet::clone(sheets[kind as usize].get_or_init(|| {
            ManuallyDrop::new(ScopeSheet::new(&NativeStyleSheet::new(
                preparsed_user_agent_rules(kind),
                MediaList::default(),
            )))
        }))
    })
}

/// The sheets of the user origin that a document has beside its injected ones, in the order they cascade.
#[derive(Clone, Default, Trace)]
pub(super) struct UserSheets {
    user_style: Option<ScopeSheet>,
    content_blocker: Option<ScopeSheet>,
    site_compatibility: Option<ScopeSheet>,
}

/// Builds the user sheets of `document` where they changed since they were last built.
pub(super) fn build_user_sheets_if_needed(document: NodeRef) {
    if !has_flag(document, STYLE_SCOPE_USER_STYLE_SHEET_NEEDS_UPDATE) {
        return;
    }
    set_flag(document, STYLE_SCOPE_USER_STYLE_SHEET_NEEDS_UPDATE, false);

    #[derive(Default)]
    struct Sources {
        user_style: Utf16String,
        site_compatibility: Utf16StringBuilder,
    }
    unsafe extern "C" fn take(sources: *mut c_void, source: FfiUserStyleSource, text: usize) {
        // SAFETY: The context is the sources below, for the duration of the call, and the callback takes over the text.
        let (sources, text) = unsafe { (&mut *sources.cast::<Sources>(), Utf16String::from_raw_owned(text)) };
        match source {
            FfiUserStyleSource::UserStyleSheet => sources.user_style = text,
            FfiUserStyleSource::SelectorToHide => {
                // NB: A text that is no selector list must not change what the rules after it mean.
                if let Ok(selectors) = parse_selector_list(
                    text.as_units(),
                    &[],
                    SelectorType::Standalone,
                    SelectorParsingMode::Standard,
                ) {
                    let selectors = selectors.into_list(StyleNestingParent::None);
                    let source = &mut sources.site_compatibility;
                    source.append(serialize_a_group_of_selectors(&selectors, None).as_units());
                    source.append_ascii(" { display: none !important; }\n");
                }
            }
        }
    }
    let mut sources = Sources::default();
    // SAFETY: The document is live, and the sources outlive the call.
    unsafe { web_css_for_each_user_style_source(document.cell(), (&raw mut sources).cast(), take) };

    let sheet_of = |text: &Utf16String, is_content_blocker| {
        (!text.is_empty()).then(|| {
            let rules = parse_the_rules_of_a_style_sheet(Some(document), text.as_units().into(), is_content_blocker);
            ScopeSheet::create(Some(document), rules, MediaList::default(), StyleSheetSource::default())
        })
    };
    let sheets = UserSheets {
        user_style: sheet_of(&sources.user_style, false),
        content_blocker: sheet_of(&content_blocker::style_sheet(document), true),
        site_compatibility: sheet_of(&sources.site_compatibility.into_utf16_string(), false),
    };
    *field_of(document).ensure().user_sheets.borrow_mut() = sheets;
}

/// Lets go of the user sheets of `document`, whose sources changed.
fn invalidate_user_sheets(document: NodeRef) {
    set_flag(document, STYLE_SCOPE_USER_STYLE_SHEET_NEEDS_UPDATE, true);
    if let Some(data) = field_of(document).get() {
        drop(data.user_sheets.take());
    }
    invalidate_style_cache(document);
    invalidate_counter_style_cache(document);
}

/// Takes in that the sources of the user sheets of `document` changed.
pub(crate) fn user_style_changed(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    invalidate_user_sheets(document);
    // NB: The new user sheet is attached in place of the old one, which restyles the elements the rules of either
    //     match. It is attached now, so a style read before the next style update sees it pending. Its rules
    //     match in shadow trees as in the document, and the animations naming its @keyframes, which the document's
    //     scope publishes, are planned again, so no element of a shadow tree restyles for it otherwise.
    // NB: A document gets its URL before its window is associated with it. The media queries of the sheets can't be
    //     evaluated until then, so the first style update records the sheets of such a document.
    let window = document.window();
    if document.document_core().style_engine_host().is_some()
        && window.is_none_or(|window| WindowCore::of_event_target(&window).associated_document() == Some(document))
    {
        record_non_author_sheets(main_thread, document);
    }
}

/// Takes in that the origin of `document`, or the host of its URL, changed, which the user sheets depend on.
pub(crate) fn document_origin_changed(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    if document.document_core().style_engine_host().is_some() {
        user_style_changed(main_thread, document);
    }
}

/// Takes in the user agent sheet for the namespace of `element`, which was inserted into its document.
pub(crate) fn require_namespace_sheet(main_thread: &MainThread<'_>, element: NodeRef) {
    let Some(element_namespace) = as_element(main_thread, element)
        .namespace()
        .map(|name| name.raw_identity())
    else {
        return;
    };
    let flag = if element_namespace == namespace::SVG.raw_identity() {
        STYLE_SCOPE_NEEDS_SVG_SHEET
    } else if element_namespace == namespace::MATHML.raw_identity() {
        STYLE_SCOPE_NEEDS_MATHML_SHEET
    } else {
        return;
    };
    let document = element.document();
    if !has_flag(document, flag) {
        set_flag(document, flag, true);
        // The first element that can match these rules is still arriving, so nothing already styled needs marking.
        invalidate_style_caches(document);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum NonAuthorOrigin {
    UserAgent,
    User,
}

/// Calls `callback` with each sheet of the origin that cascades in `document`.
pub(crate) fn non_author_sheets(
    document: NodeRef,
    origin: NonAuthorOrigin,
    callback: &mut dyn FnMut(&NativeStyleSheet),
) {
    match origin {
        NonAuthorOrigin::UserAgent => {
            callback(&user_agent_sheet(UserAgentStyleSheetKind::Default));
            if document.document_core().in_quirks_mode() {
                callback(&user_agent_sheet(UserAgentStyleSheetKind::QuirksMode));
            }
            // Each sheet declares a default namespace, so even its universal selector only matches elements in that
            // namespace.
            if has_flag(document, STYLE_SCOPE_NEEDS_MATHML_SHEET) {
                callback(&user_agent_sheet(UserAgentStyleSheetKind::MathML));
            }
            if has_flag(document, STYLE_SCOPE_NEEDS_SVG_SHEET) {
                callback(&user_agent_sheet(UserAgentStyleSheetKind::SVG));
            }
        }
        NonAuthorOrigin::User => {
            build_user_sheets_if_needed(document);
            let sheets = field_of(document)
                .get()
                .map(|data| data.user_sheets.borrow().clone())
                .unwrap_or_default();
            for sheet in [sheets.user_style, sheets.content_blocker, sheets.site_compatibility]
                .iter()
                .flatten()
            {
                callback(sheet);
            }
            for_each_sheet(document, FfiScopeSheets::InjectedUser, callback);
        }
    }
}

/// What decides which user-agent and user sheets a document holds, and the namespace its HTML elements are in.
#[derive(Clone, Copy, PartialEq, Eq)]
struct NonAuthorSheetsKey {
    in_quirks_mode: bool,
    is_html_document: bool,
    /// The flags of its scope for the sheets of namespaces it needs.
    namespace_sheets: u16,
    /// The identity of each user sheet, which is rebuilt rather than edited, or 0.
    user_style_sheet: u64,
    content_blocker_sheet: u64,
    site_compatibility_sheet: u64,
    injected_user_sheets_version: u64,
}

impl NonAuthorSheetsKey {
    fn of(document: NodeRef) -> Self {
        build_user_sheets_if_needed(document);
        let core = document.document_core();
        let mut key = Self {
            in_quirks_mode: core.in_quirks_mode(),
            is_html_document: core.is_html_document(),
            namespace_sheets: flags_of(document).get() & (STYLE_SCOPE_NEEDS_SVG_SHEET | STYLE_SCOPE_NEEDS_MATHML_SHEET),
            user_style_sheet: 0,
            content_blocker_sheet: 0,
            site_compatibility_sheet: 0,
            injected_user_sheets_version: 0,
        };
        if let Some(data) = field_of(document).get() {
            let sheets = data.user_sheets.borrow();
            let identity = |sheet: &Option<ScopeSheet>| sheet.as_ref().map_or(0, |sheet| sheet.identity());
            key.user_style_sheet = identity(&sheets.user_style);
            key.content_blocker_sheet = identity(&sheets.content_blocker);
            key.site_compatibility_sheet = identity(&sheets.site_compatibility);
            key.injected_user_sheets_version = data.injected_user_sheets_version.get();
        }
        key
    }
}

/// Queues `change` to the sheet with the sheet number `sheet`, which names none where it is 0.
fn queue_sheet_change(host: &DocumentHost, sheet: u32, change: impl FnOnce(SheetID) -> StyleChange) {
    if let Some(sheet) = sheet.checked_sub(1).map(SheetID) {
        host.queue_change(ArenaChange::Style(change(sheet)));
    }
}

fn detach_sheet(host: &DocumentHost, sheet: u32) {
    queue_sheet_change(host, sheet, |sheet| StyleChange::DetachSheet {
        sheet,
        tree_scope: TreeScopeID(0),
    });
}

#[derive(Clone, Copy)]
struct RecordedSheet {
    identity: u64,
    sheet: u32,
}

/// The sheets a document recorded, in cascade order, and the key they were collected under.
#[derive(Default)]
pub(crate) struct NonAuthorSheets {
    pub(super) has_text_selectors: Cell<bool>,
    key: Cell<Option<NonAuthorSheetsKey>>,
    recorded: RefCell<Vec<RecordedSheet>>,
}

impl NonAuthorSheets {
    pub(super) fn content_blocker_sheet(&self) -> u64 {
        self.key.get().map_or(0, |key| key.content_blocker_sheet)
    }

    fn match_identities(&self, identities: &[u64]) -> bool {
        self.recorded
            .borrow()
            .iter()
            .map(|recorded| recorded.identity)
            .eq(identities.iter().copied())
    }
}

/// Whether the user-agent and user sheets that `document` holds are the ones it recorded with its style engine, in
/// order.
pub(super) fn non_author_sheets_are_recorded(document: NodeRef) -> bool {
    host_of(document).non_author_sheets().key.get() == Some(NonAuthorSheetsKey::of(document))
}

/// Records the user-agent and user sheets of `document` with its style engine in place of those it recorded before.
pub(crate) fn record_non_author_sheets(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    // OPTIMIZATION: The sheets follow from the key, so an unchanged key leaves nothing to collect or compare.
    let key = NonAuthorSheetsKey::of(document);
    let host = host_of(document);
    let records = host.non_author_sheets();
    if records.key.get() == Some(key) {
        return;
    }

    let mut sheets = Vec::new();
    for (origin, cascade_origin) in [
        (NonAuthorOrigin::UserAgent, CascadeOrigin::UserAgent),
        (NonAuthorOrigin::User, CascadeOrigin::User),
    ] {
        non_author_sheets(document, origin, &mut |sheet| {
            sheets.push((ScopeSheet::new(sheet), cascade_origin));
        });
    }
    sheet_input::publish_document_kind(host, document);
    if records.content_blocker_sheet() != key.content_blocker_sheet {
        let content_blocker = sheets
            .iter()
            .find(|(sheet, _)| sheet.identity() == key.content_blocker_sheet);
        publish_text_selectors(host, content_blocker.map(|(sheet, _)| &**sheet));
    }
    let identities: Vec<u64> = sheets.iter().map(|(sheet, _)| sheet.identity()).collect();
    let mut attach = |main_thread: &mut MainThread<'_>, index: usize, successor: u32| {
        let (sheet, origin) = &sheets[index];
        sheet_input::attach_non_author_sheet(main_thread, host, document, sheet, *origin, successor)
    };
    if !records.match_identities(&identities) {
        sheet_input::flush_deferred_style_change_event(main_thread, document);
    }
    record(main_thread, document, host, records, &identities, &mut attach);
    records.key.set(Some(key));
    if sheets.iter().any(|(_, origin)| *origin == CascadeOrigin::User) {
        super::scope_sheets::publish_cascade_layer_order(main_thread, document, None);
    }
}

/// Publishes the selector lists of `content_blocker`, the content blocker sheet of the document, that use the text of
/// elements.
fn publish_text_selectors(host: &DocumentHost, content_blocker: Option<&NativeStyleSheet>) {
    let mut lists = Vec::new();
    if let Some(sheet) = content_blocker {
        let _ = sheet.rules().visit_rules(&mut |rule| {
            if let Some(list) = rule.selectors()
                && list
                    .selectors
                    .iter()
                    .any(|selector| selector.arena_has_text_selectors() && super::text_selectors::uses_text(selector))
            {
                lists.push(list.selectors);
            }
            std::ops::ControlFlow::Continue(())
        });
    }
    let has_text_selectors = &host.non_author_sheets().has_text_selectors;
    if has_text_selectors.replace(!lists.is_empty()) || !lists.is_empty() {
        host.write_rules(super::rule_writes::RuleWrite::TextSelectors(lists));
    }
}

/// Records the sheets with the native identities `identities`, in cascade order, in place of the sheets recorded
/// before. A set that keeps the order of the sheets it had attaches only the sheets new to it; any other difference
/// attaches the set again whole. `attach` attaches the sheet at an index before the sheet number given, and answers the
/// sheet number it took.
fn record(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    host: &DocumentHost,
    records: &NonAuthorSheets,
    identities: &[u64],
    attach: &mut dyn FnMut(&mut MainThread<'_>, usize, u32) -> u32,
) {
    if records.match_identities(identities) {
        return;
    }
    sheet_input::join_deferred_style_change_event_to_next_update(document);
    let mut first_author_sheet = 0;
    for_each_sheet(document, FfiScopeSheets::List, &mut |sheet| {
        if first_author_sheet == 0 {
            first_author_sheet = sheet.engine.engine_sheet_id.get();
        }
    });
    if records.match_identities(identities) {
        return;
    }

    // OPTIMIZATION: Adding a namespace sheet or replacing the user sheet preserves the relative order of
    //               the remaining sheets. Only detach removed sheets and insert new ones before their successors.
    let recorded = records.recorded.borrow().clone();
    let recorded_index_of = |identity: u64| recorded.iter().position(|recorded| recorded.identity == identity);
    let mut previous = None;
    let mut keep_their_order = true;
    for &identity in identities {
        let Some(index) = recorded_index_of(identity) else {
            continue;
        };
        if previous.is_some_and(|previous| index < previous) {
            keep_their_order = false;
            break;
        }
        previous = Some(index);
    }

    if keep_their_order {
        for entry in &recorded {
            if !identities.contains(&entry.identity) {
                detach_sheet(host, entry.sheet);
            }
        }
        let mut updated = Vec::with_capacity(identities.len());
        for (index, &identity) in identities.iter().enumerate() {
            if let Some(recorded_index) = recorded_index_of(identity) {
                updated.push(recorded[recorded_index]);
                continue;
            }
            let successor = identities[index + 1..]
                .iter()
                .find_map(|&next| recorded_index_of(next))
                .map_or(first_author_sheet, |recorded_index| recorded[recorded_index].sheet);
            let sheet = attach(main_thread, index, successor);
            updated.push(RecordedSheet { identity, sheet });
        }
        *records.recorded.borrow_mut() = updated;
        return;
    }

    for entry in &recorded {
        detach_sheet(host, entry.sheet);
    }
    records.recorded.borrow_mut().clear();
    for (index, &identity) in identities.iter().enumerate() {
        let sheet = attach(main_thread, index, first_author_sheet);
        records.recorded.borrow_mut().push(RecordedSheet { identity, sheet });
    }
}

/// Records whether the conditions of the recorded sheet with the native identity `identity` hold, if one is recorded.
pub(crate) fn set_conditions_hold(host: &DocumentHost, identity: u64, conditions_hold: bool) {
    let sheet = host
        .non_author_sheets()
        .recorded
        .borrow()
        .iter()
        .find(|recorded| recorded.identity == identity)
        .map(|recorded| recorded.sheet);
    if let Some(sheet) = sheet {
        queue_sheet_change(host, sheet, |sheet| StyleChange::SetSheetConditionsHold {
            sheet,
            conditions_hold,
        });
    }
}
