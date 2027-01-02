/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a file has of the style sheets of style elements, whose rules are in the text of the elements.

use ak::Utf16String;
use libsnapshot_rust::{Refusal, Snapshot, Writer};

use crate::css::style::scope_sheets::{FfiScopeSheets, for_each_sheet};
use crate::css::style::sheet_input;
use crate::css::style_sheet::{NativeStyleSheet, NativeStyleSheetFlag};
use crate::dom::bindings::main_thread_and_node;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::queries::child_text_content;
use crate::html::style_element::{associated_sheet, restore_associated_css_style_sheet};
use crate::stage::{MainThread, OnMainThread};

/// The style sheet of an element, besides what its text and the attributes of the element say of it.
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
        associated_sheet(element).map(|sheet| Self::of_sheet(&sheet))
    }

    pub(super) fn of_sheet(sheet: &NativeStyleSheet) -> Self {
        Self {
            title: sheet.title(),
            is_disabled: sheet.flag(NativeStyleSheetFlag::Disabled),
        }
    }

    /// For `sheet`, which has got its owner node.
    pub(crate) fn put_into(&self, main_thread: &mut MainThread<'_>, sheet: &NativeStyleSheet) {
        sheet.set_title(self.title.clone());
        sheet_input::change_disabled_flag(main_thread, sheet, self.is_disabled);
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

/// Refuses the page if the text that the file has for a style sheet doesn't say what the rules of the sheet are.
pub fn refuse_style_sheets_without_their_text(cx: impl OnMainThread, document: &NodeCell, writer: &mut Writer<'_>) {
    let (main_thread, document) = main_thread_and_node(cx, document);
    for_each_sheet(document, FfiScopeSheets::List, &mut |sheet| {
        let rules = sheet.native_rules();
        let text = rules.source_text();
        // NB: The rules are shared until script asks for one of them, which it can change from then on. A sheet without a
        //     text has none to share.
        let are_as_parsed = rules.shared_contents().is_some() || (text.is_none() && rules.is_empty());
        if !are_as_parsed {
            writer.refuse("a style sheet whose rules script has looked at");
        }
        let owner = sheet.engine.owner_node();
        match owner.map(|owner| (owner, owner.class_id())) {
            Some((element, NodeClassId::HTMLStyleElement)) => {
                if text.unwrap_or_default() != child_text_content(&main_thread, element) {
                    writer.refuse("a style sheet whose element has another text");
                }
            }
            // NB: See SavedLoadedStyleSheet.
            Some((_, NodeClassId::HTMLLinkElement)) => {}
            _ => writer.refuse("a style sheet of something else than a style or link element"),
        }
    });
}
