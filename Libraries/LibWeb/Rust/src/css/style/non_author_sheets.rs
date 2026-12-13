/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The user-agent and user sheets a document records with its style engine.

use super::boundary::StyleChange;
use super::pipeline::rule_store::SheetID;
use super::tree::TreeScopeID;
use crate::render_state::{ArenaChange, DocumentHost};
use std::cell::{Cell, RefCell};
use std::ffi::c_void;

/// What decides which user-agent and user sheets a document holds, and the namespace its HTML elements are in.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct FfiNonAuthorSheetsKey {
    pub in_quirks_mode: bool,
    pub needs_mathml_and_svg_user_agent_style_sheets: bool,
    pub is_html_document: bool,
    /// The native identity of the user sheet, which is rebuilt rather than edited, or 0.
    pub user_style_sheet: u64,
    pub injected_user_style_sheets_version: u64,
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
    key: Cell<Option<FfiNonAuthorSheetsKey>>,
    recorded: RefCell<Vec<RecordedSheet>>,
}

impl NonAuthorSheets {
    fn match_identities(&self, identities: &[u64]) -> bool {
        self.recorded
            .borrow()
            .iter()
            .map(|recorded| recorded.identity)
            .eq(identities.iter().copied())
    }
}

/// Flushes what the document defers and answers the sheet number of its first author sheet, or 0.
pub type FfiPrepareNonAuthorSheets = unsafe extern "C" fn(*mut c_void) -> u32;

/// Attaches the collected sheet at an index before the sheet number given, and answers the sheet number it took.
pub type FfiAttachNonAuthorSheet = unsafe extern "C" fn(*mut c_void, usize, u32) -> u32;

/// Whether the document's recorded sheets were collected under `key`.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_non_author_sheets_are_recorded(
    host: &DocumentHost,
    key: &FfiNonAuthorSheetsKey,
) -> bool {
    host.non_author_sheets().key.get() == Some(*key)
}

/// Records the sheets with the native identities `identities`, collected under `key` in cascade order, in place of the
/// sheets recorded before. A set that keeps the order of the sheets it had attaches only the sheets new to it; any other
/// difference attaches the set again whole.
///
/// # Safety
///
/// `prepare` and `attach` must be safe to call with `context` for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn style_engine_record_non_author_sheets(
    host: &DocumentHost,
    key: &FfiNonAuthorSheetsKey,
    identities: ak::Span<'_, u64>,
    context: *mut c_void,
    prepare: FfiPrepareNonAuthorSheets,
    attach: FfiAttachNonAuthorSheet,
) {
    let records = host.non_author_sheets();
    let identities = identities.as_slice();
    // SAFETY: Guaranteed by the caller.
    unsafe { record(host, records, identities, context, prepare, attach) };
    records.key.set(Some(*key));
}

/// # Safety
///
/// As for [`style_engine_record_non_author_sheets`].
unsafe fn record(
    host: &DocumentHost,
    records: &NonAuthorSheets,
    identities: &[u64],
    context: *mut c_void,
    prepare: FfiPrepareNonAuthorSheets,
    attach: FfiAttachNonAuthorSheet,
) {
    if records.match_identities(identities) {
        return;
    }
    // SAFETY: Guaranteed by the caller.
    let first_author_sheet = unsafe { prepare(context) };
    if records.match_identities(identities) {
        return;
    }

    // OPTIMIZATION: A document takes in the MathML and SVG user-agent sheets once it first holds such an element, and a
    //               new user sheet replaces the old one. The sheets recorded before that stay keep their places among
    //               them, so only the sheets that left are detached and the new ones attached, each before the sheet that
    //               follows it, rather than detaching every sheet and routing all of their rules again.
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
            // SAFETY: Guaranteed by the caller.
            let sheet = unsafe { attach(context, index, successor) };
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
        // SAFETY: Guaranteed by the caller.
        let sheet = unsafe { attach(context, index, first_author_sheet) };
        records.recorded.borrow_mut().push(RecordedSheet { identity, sheet });
    }
}

/// Records whether the conditions of the recorded sheet with the native identity `identity` hold, if one is recorded.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_set_non_author_sheet_conditions_hold(
    host: &DocumentHost,
    identity: u64,
    conditions_hold: bool,
) {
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
