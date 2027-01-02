/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a native sheet keeps of the documents and shadow roots that hold it, and of its program in the style engine.

use crate::css::style_sheet::{NativeStyleSheet, NativeStyleSheetFlag};
use crate::dom::bindings::OnMainThread;
use crate::dom::node::NodeCell;
use crate::dom::node_core::NodeMember;
use crate::dom::node_ref::NodeRef;
use crate::dom::page_snapshot::saved_style_element::SavedStyleSheet;
use crate::dom::slots::NodeListField;
use crate::dom::strings::StringField;
use libgc_api::{Trace, Visitor};
use libsnapshot_rust::SnapshotInParts;
use std::cell::Cell;
use std::rc::Rc;

/// SheetEngineState::flags: whether the sheet's rules are compiled in a program the document's sheets with the same
/// contents share.
pub const SHEET_ENGINE_SHARES_COMPILED_STYLE_SHEET: u8 = 1 << 0;
/// SheetEngineState::flags: whether the sheet stopped sharing a program for good, as its rules changed.
pub const SHEET_ENGINE_COMPILED_STYLE_SHEET_IS_UNSHAREABLE: u8 = 1 << 1;

/// How many owners a sheet finds by walking them, past which it keeps their positions in a map.
const OWNERS_FOUND_BY_WALKING: usize = 8;

/// What a native sheet keeps of how its documents hold it.
#[derive(SnapshotInParts)]
pub struct SheetEngineState {
    /// The documents and shadow roots the sheet is a style sheet of.
    #[snapshot(made_again = "as the document gets its style sheets")]
    pub(super) owners: NodeListField,
    /// https://drafts.csswg.org/cssom/#concept-css-style-sheet-owner-node
    #[snapshot(made_again = "as the document gets its style sheets")]
    pub(super) owner_node: NodeMember,
    /// https://drafts.csswg.org/cssom/#concept-css-style-sheet-constructor-document
    #[snapshot(refused = "a constructed style sheet")]
    pub(super) constructor_document: NodeMember,
    /// The document that the sheet was parsed for.
    #[snapshot(made_again = "as the document gets its style sheets")]
    pub(super) parsing_document: NodeMember,
    /// The identity the sheet's occurrences in tree scopes are named by, which a style element's new sheet takes over
    /// from the one it replaces.
    #[snapshot(made_again = "as style runs again")]
    pub(super) occurrence_id: Cell<u64>,
    /// https://drafts.csswg.org/cssom/#concept-css-style-sheet-title
    #[snapshot(in_part = SavedStyleSheet::title)]
    pub(super) title: StringField,
    /// The sheet number of the sheet's program, or 0 while it has none. A constructed sheet keeps its number per
    /// document instead, see SheetInputs.
    #[snapshot(made_again = "as style runs again")]
    pub(super) engine_sheet_id: Cell<u32>,
    /// The SHEET_ENGINE_* flags.
    #[snapshot(made_again = "as style runs again")]
    pub(super) flags: Cell<u8>,
    /// What the rules of a constructed or user agent sheet define, which is collected once for every scope that
    /// takes the sheet in, or null until it is.
    #[snapshot(made_again = "as style runs again")]
    pub(super) rule_cache: Cell<*mut super::rule_cache::StyleRuleCache>,
}

impl SheetEngineState {
    pub(crate) fn new(occurrence_id: u64) -> Self {
        Self {
            owners: NodeListField::new(),
            owner_node: NodeMember::null(),
            constructor_document: NodeMember::null(),
            parsing_document: NodeMember::null(),
            occurrence_id: Cell::new(occurrence_id),
            engine_sheet_id: Cell::new(0),
            title: StringField::from_owned(ak::Utf16String::from_ascii(b"")),
            flags: Cell::new(0),
            rule_cache: Cell::new(std::ptr::null_mut()),
        }
    }

    pub(super) fn flag(&self, flag: u8) -> bool {
        self.flags.get() & flag != 0
    }

    pub(super) fn set_flag(&self, flag: u8, value: bool) {
        let flags = self.flags.get() & !flag;
        self.flags.set(if value { flags | flag } else { flags });
    }

    pub(crate) fn owner_node(&self) -> Option<NodeRef> {
        // SAFETY: The sheet traces its owner node.
        unsafe { NodeRef::from_member(&self.owner_node) }
    }

    pub(super) fn constructor_document(&self) -> Option<NodeRef> {
        // SAFETY: The sheet traces its constructor document.
        unsafe { NodeRef::from_member(&self.constructor_document) }
    }

    pub(super) fn parsing_document(&self) -> Option<NodeRef> {
        // SAFETY: The sheet traces the document it was parsed for.
        unsafe { NodeRef::from_member(&self.parsing_document) }
    }

    /// Drops what the rules of the sheet define, to be collected anew.
    pub(super) fn drop_rule_cache(&self) {
        let cache = self.rule_cache.replace(std::ptr::null_mut());
        if !cache.is_null() {
            // SAFETY: The field owns the cache it holds.
            drop(unsafe { Box::from_raw(cache) });
        }
    }

    /// Forgets the nodes and the title, as nothing holds the sheet any more.
    pub(crate) fn release(&self) {
        self.owners.free();
        self.owner_node.set(None);
        self.constructor_document.set(None);
        self.parsing_document.set(None);
        self.drop_rule_cache();
        // SAFETY: The field holds a string, whose code units nothing borrows.
        drop(unsafe { self.title.replace(ak::Utf16String::from_ascii(b"")) });
    }
}

// SAFETY: Visits every node the state names. The other fields hold no cells.
unsafe impl Trace for SheetEngineState {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        for owner in self.owners.pointers() {
            visitor.visit_member(owner);
        }
        visitor.visit_member(&self.owner_node);
        visitor.visit_member(&self.constructor_document);
        visitor.visit_member(&self.parsing_document);
    }
}

impl Drop for SheetEngineState {
    fn drop(&mut self) {
        self.owners.free();
        self.drop_rule_cache();
        // SAFETY: The field holds a string, which nothing reads after this.
        drop(unsafe { self.title.take() });
    }
}

impl NativeStyleSheet {
    pub(super) fn constructed(&self) -> bool {
        self.flag(NativeStyleSheetFlag::Constructed)
    }

    pub(super) fn conditions_hold(&self) -> bool {
        !self.flag(NativeStyleSheetFlag::Disabled) && self.media_matches()
    }

    pub(super) fn position_of_owner(&self, owner: NodeRef) -> Option<usize> {
        let positions = self.owner_positions.take();
        let position = match &positions {
            Some(positions) => positions
                .get(&owner.pointer().compressed())
                .map(|&index| index as usize),
            None => self.engine.owners.position(owner),
        };
        self.owner_positions.set(positions);
        position
    }

    /// The bytes the owner list of the sheet and the map of their positions take on the heap.
    pub(crate) fn owners_heap_bytes(&self) -> usize {
        let positions = self.owner_positions.take();
        let bytes = self.engine.owners.capacity() * size_of::<NodeMember>()
            + positions.as_deref().map_or(0, crate::heap_size::map_bytes);
        self.owner_positions.set(positions);
        bytes
    }

    pub(crate) fn add_owner(&self, owner: NodeRef) {
        let owners = &self.engine.owners;
        if let Some(mut positions) = self.owner_positions.take() {
            positions.entry(owner.pointer().compressed()).or_insert_with(|| {
                let index = owners.len();
                owners.push(owner);
                index as u32
            });
            self.owner_positions.set(Some(positions));
            return;
        }

        if owners.position(owner).is_some() {
            return;
        }
        owners.push(owner);
        if owners.len() > OWNERS_FOUND_BY_WALKING {
            let positions = (0..owners.len())
                .map(|index| (owners.get(index).pointer().compressed(), index as u32))
                .collect();
            self.owner_positions.set(Some(Box::new(positions)));
        }
    }

    pub(crate) fn remove_owner(&self, owner: NodeRef) {
        let Some(index) = self.position_of_owner(owner) else {
            return;
        };
        let engine = &self.engine;
        let last = engine.owners.get(engine.owners.len() - 1);
        engine.owners.swap_remove(index);
        let mut positions = self.owner_positions.take();
        if let Some(map) = &mut positions {
            map.remove(&owner.pointer().compressed());
            if last != owner {
                map.insert(last.pointer().compressed(), index as u32);
            }
            if engine.owners.is_empty() {
                positions = None;
            }
        }
        self.owner_positions.set(positions);
    }

    /// The sheet whose program the rules of this one are compiled in: an imported sheet's rules cascade in the program
    /// of the outermost sheet importing it. A constructed sheet keeps its numbers per document, so it is its own.
    pub(super) fn compiled_sheet(&self) -> Option<Rc<NativeStyleSheet>> {
        let mut sheet = self.retained();
        while !sheet.constructed() && sheet.engine.engine_sheet_id.get() == 0 {
            sheet = sheet.parent()?;
        }
        Some(sheet)
    }

    /// Whether the sheet imports, or is imported by, another.
    pub(super) fn is_in_import_graph(&self) -> bool {
        let mut has_import = false;
        self.visit_import_rules(&mut |_, _| has_import = true);
        has_import || self.parent().is_some()
    }

    pub(super) fn has_document_owner(&self) -> bool {
        (0..self.engine.owners.len()).any(|index| self.engine.owners.get(index).is_document())
    }

    /// The document of the first owner, or else of the owner node, or none.
    pub(super) fn owning_document(&self) -> Option<NodeRef> {
        if !self.engine.owners.is_empty() {
            return Some(self.engine.owners.get(0).document());
        }
        self.owner_node_of_import_chain().map(NodeRef::document)
    }

    pub(super) fn occurrence_id(&self) -> u64 {
        self.engine.occurrence_id.get()
    }

    pub(super) fn shares_compiled_style_sheet(&self) -> bool {
        self.engine.flag(SHEET_ENGINE_SHARES_COMPILED_STYLE_SHEET)
    }

    pub(super) fn set_shares_compiled_style_sheet(&self, shares: bool) {
        self.engine.set_flag(SHEET_ENGINE_SHARES_COMPILED_STYLE_SHEET, shares);
    }

    /// Whether the constructor document of the sheet is the node document of `node`.
    pub fn was_constructed_for(&self, cx: impl OnMainThread, node: &NodeCell) -> bool {
        self.engine.constructor_document() == Some(crate::dom::bindings::node(cx, node).document())
    }

    /// https://drafts.csswg.org/cssom/#concept-css-style-sheet-constructor-document
    pub fn constructor_document_cell(&self, _: impl OnMainThread) -> Option<&NodeCell> {
        // SAFETY: The sheet traces its constructor document.
        self.engine
            .constructor_document()
            .map(|document| unsafe { &*std::ptr::from_ref(document.cell()) })
    }

    /// Whether `node` is one of the documents and shadow roots that hold the sheet.
    pub fn is_owned_by(&self, cx: impl OnMainThread, node: &NodeCell) -> bool {
        self.position_of_owner(crate::dom::bindings::node(cx, node)).is_some()
    }

    /// https://drafts.csswg.org/cssom/#concept-css-style-sheet-title
    pub fn title(&self) -> ak::Utf16String {
        self.engine.title.to_utf16_string()
    }

    /// https://drafts.csswg.org/cssom/#concept-css-style-sheet-title
    pub(crate) fn set_title(&self, title: ak::Utf16String) {
        // SAFETY: The field holds a string, whose code units nothing borrows.
        drop(unsafe { self.engine.title.replace(title) });
    }

    /// https://drafts.csswg.org/cssom/#concept-css-style-sheet-owner-node
    ///
    /// # Safety
    ///
    /// The caller roots or wraps the node before it next calls into C++.
    pub unsafe fn owner_node_cell(&self, _: impl OnMainThread) -> Option<&NodeCell> {
        // SAFETY: Guaranteed by the caller.
        self.engine
            .owner_node()
            .map(|node| unsafe { &*std::ptr::from_ref(node.cell()) })
    }
}
