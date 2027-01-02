/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a file has of the style sheets of style elements. Their rules are in the text of the elements.

use ak::Utf16String;
use libsnapshot_rust::{Refusal, Snapshot, Writer};

use crate::css::style::scope_sheets::{FfiScopeSheets, for_each_sheet};
use crate::css::style_sheet::{NativeStyleSheet, NativeStyleSheetFlag};
use crate::dom::bindings::main_thread_and_node;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::queries::child_text_content;
use crate::html::style_element::{associated_sheet, restore_associated_css_style_sheet};
use crate::stage::{MainThread, OnMainThread};

/// The style sheet of a style element, besides what the text and the attributes of the element say of it.
#[derive(Snapshot)]
pub struct SavedStyleSheet {
    /// The title attribute that the element had when it got the sheet.
    #[snapshot("title")]
    pub title: Utf16String,
    #[snapshot("disabled flag")]
    pub is_disabled: bool,
}

impl SavedStyleSheet {
    pub(super) fn of(element: NodeRef) -> Option<Self> {
        if element.class_id() != NodeClassId::HTMLStyleElement {
            return None;
        }
        associated_sheet(element).map(|sheet| Self {
            title: sheet.title(),
            is_disabled: sheet.flag(NativeStyleSheetFlag::Disabled),
        })
    }

    /// Gives `element`, which has joined its tree and has all of its text, the sheet. Runs no script.
    pub fn restore(&self, cx: impl OnMainThread, element: &NodeCell) -> Result<(), Refusal> {
        let (mut main_thread, element) = main_thread_and_node(cx, element);
        let can_have_it = element.class_id() == NodeClassId::HTMLStyleElement && element.is_connected();
        if !can_have_it || associated_sheet(element).is_some() {
            return Err(Refusal::damaged("a style sheet of an element that can't have it"));
        }
        restore_associated_css_style_sheet(&mut main_thread, element, self);
        Ok(())
    }
}

/// Refuses the page if the text of a style element doesn't say what the rules of its sheet are.
pub fn refuse_style_sheets_without_their_text(cx: impl OnMainThread, document: &NodeCell, writer: &mut Writer<'_>) {
    let (main_thread, document) = main_thread_and_node(cx, document);
    for_each_sheet(document, FfiScopeSheets::List, &mut |sheet| match sheet
        .engine
        .owner_node()
        .filter(|owner| owner.class_id() == NodeClassId::HTMLStyleElement)
    {
        Some(element) => refuse_sheet_without_its_text(&main_thread, element, sheet, writer),
        None => writer.refuse("a style sheet of something else than a style element"),
    });
}

fn refuse_sheet_without_its_text(
    main_thread: &MainThread<'_>,
    element: NodeRef,
    sheet: &NativeStyleSheet,
    writer: &mut Writer<'_>,
) {
    // NB: They are shared until script asks for one of them, which it can change from then on.
    if sheet.native_rules().shared_contents().is_none() {
        writer.refuse("a style sheet whose rules script has looked at");
    }
    if sheet.native_rules().source_text() != Some(child_text_content(main_thread, element)) {
        writer.refuse("a style sheet whose element has another text");
    }
}
