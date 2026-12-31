/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a font computer publishes for font resolution, and what a change of it does to the cascades resolved so far and
//! to the styles that name them.

use super::arrivals::request_frame_for_first_non_replayable_input;
use super::boundary::{LoadedFontFaceFills, StyleChange};
use super::engine_calls::{EngineWrite, queue};
use super::font_cascade::{generic_font_uses_feature_values_for_family, names_any_family};
use super::font_cascade_memo::{ChangedCascade, FontCascadeMemo};
use super::font_face_snapshot::{
    FontFaceSnapshot, FontFaceTable, FontFeatureValuesByScope, FontFeatureValuesDeclaration, FontFeatureValuesScope,
};
use super::font_resolution::PublishedFontFaces;
use super::scope_sheets::{FfiScopeSheets, for_each_sheet, style_engine_tree_scope};
use super::sheet_input::host_of;
use super::tree::TreeScopeID;
use crate::bindings_hooks::bindings_hooks;
use crate::css::custom_properties::Utf16SliceExt;
use crate::css::font_palette_values::DeclaredFontPaletteValues;
use crate::css::rule::{FfiRuleTraversalOrder, NativeRuleType};
use crate::css::style_sheet::{NativeStyleSheet, NativeStyleSheetFlag};
use crate::dom::document_shadow_roots::shadow_roots;
use crate::dom::node::NodeCell;
use crate::dom::node_ref::NodeRef;
use crate::layout::layout_changes::relayout_users_of_font_lists;
use crate::render_state::ArenaChange;
use crate::stage::{MainThread, OnMainThread, ScriptHook};
use ak::Utf16FlyString;
use libgfx_rust::font::{FrozenFontFills, FrozenFontList};
use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// What the bindings do with the font computer of a document, which they keep.
/// Only a ScriptHook can run script, or update style or layout.
pub struct FontComputerHooks {
    /// Gives the style engine the table and the cascades, where they moved since it was last given them.
    pub publish: fn(document: &NodeCell),
    /// Takes in the fonts passes resolved against a table older than the document's.
    pub take_in_resolutions_against_older_tables: fn(document: &NodeCell),
    /// Has the elements whose styles use a font that resolves differently since the transaction flew styled again.
    pub did_end_flown_style_drain: fn(document: &NodeCell),
    /// Has the FontFaceSet of the document, which may have stopped being pending on the environment, take a look.
    pub did_change_environment: fn(document: &NodeCell),
    /// The generation of the font environment, which moves as what a font resolution would answer changes.
    pub environment_generation: fn(document: &NodeCell) -> u64,
    /// Requests the loads that render passes wanted, once a pass has ended, and answers whether any face was requested.
    pub request_wanted_pending_faces: ScriptHook<fn() -> bool>,
}

pub(crate) fn font_computer_hooks(_main_thread: &mut MainThread<'_>) -> &'static FontComputerHooks {
    &bindings_hooks().font_computers
}

/// Adds the faces of a font computer to the table that it publishes.
pub type AddFontFaces<'a> = &'a dyn Fn(&mut FontFaceTable);

/// What font resolution answers changed for: families, and font lists.
#[derive(Default)]
struct FontInputChanges {
    families: Vec<Box<[u16]>>,
    font_lists: Vec<Arc<FrozenFontList>>,
}

impl FontInputChanges {
    fn is_empty(&self) -> bool {
        self.families.is_empty() && self.font_lists.is_empty()
    }
}

/// A cascade waiting on faces that loaded, and the cascade the newer @font-face table resolves its request to, which
/// filling the loaded faces into the first makes it select as.
struct LoadedFaceFill {
    font_list: Arc<FrozenFontList>,
    resolved: Arc<FrozenFontList>,
}

/// What font resolution answers changed beside a style update that flew, which computed styles from the old answers: the
/// elements that use the changed fonts are found once the transaction's drain installed them.
#[derive(Default)]
struct ChangesBesideFlownTransaction {
    changes: FontInputChanges,
    loaded_face_fills: Vec<LoadedFaceFill>,
}

/// The state of a font computer that font resolution reads. The thread of its document alone uses it. A style pass reads
/// the published faces on other threads, which are immutable, and the memo, which is behind its lock.
pub struct FontComputerState {
    /// The @font-face table at the current font environment generation, and the cascades resolved for this document.
    /// Inside a font face change batch the live table moves ahead of it, and the generation catches up when the batch
    /// ends; nothing resolves a font in between.
    font_faces: RefCell<PublishedFontFaces>,
    feature_values: RefCell<Arc<FontFeatureValuesByScope>>,
    environment_generation: Cell<u64>,
    has_published_font_faces: Cell<bool>,
    has_published_font_feature_values: Cell<bool>,
    font_face_change_batch_depth: Cell<u32>,
    batched_font_face_change_families: RefCell<Vec<Utf16FlyString>>,
    beside_flown_transaction: RefCell<Option<Box<ChangesBesideFlownTransaction>>>,
}

impl Default for FontComputerState {
    fn default() -> Self {
        Self {
            font_faces: RefCell::default(),
            feature_values: RefCell::default(),
            environment_generation: Cell::new(next_environment_generation()),
            has_published_font_faces: Cell::new(false),
            has_published_font_feature_values: Cell::new(false),
            font_face_change_batch_depth: Cell::new(0),
            batched_font_face_change_families: RefCell::default(),
            beside_flown_transaction: RefCell::default(),
        }
    }
}

// NB: No two font computers ever share a generation, so a font that one of them chose never passes for a font of
//     another, for example after a canvas moves to another document.
fn next_environment_generation() -> u64 {
    static NEXT_ENVIRONMENT_GENERATION: AtomicU64 = AtomicU64::new(1);
    NEXT_ENVIRONMENT_GENERATION.fetch_add(1, Ordering::Relaxed)
}

impl FontComputerState {
    pub fn environment_generation(&self) -> u64 {
        self.environment_generation.get()
    }

    // Every change to what a font resolution would answer passes through here. Nothing else may touch
    // environment_generation.
    fn bump_environment_generation(&self, document: Option<NodeRef>) -> u64 {
        if let Some(document) = document
            && let Some(host) = document.document_core().style_engine_host()
        {
            host.engine_memo().needs_pass_for_read.set(true);
        }
        let generation = next_environment_generation();
        self.environment_generation.set(generation);
        self.has_published_font_faces.set(false);
        generation
    }

    fn memo(&self) -> Arc<FontCascadeMemo> {
        self.font_faces.borrow().memo.clone()
    }

    fn snapshot(&self) -> Arc<FontFaceSnapshot> {
        self.font_faces.borrow().snapshot.clone()
    }

    /// What a font resolution reads of the font computer of `document`, or of a worker.
    pub fn published_font_faces(
        &self,
        cx: impl OnMainThread,
        document: Option<&NodeCell>,
        add_faces: AddFontFaces<'_>,
    ) -> PublishedFontFaces {
        self.publish_font_faces_if_needed(
            document.map(|document| crate::dom::bindings::node(cx, document)),
            add_faces,
        );
        self.font_faces.borrow().clone()
    }

    fn publish_font_faces_if_needed(&self, document: Option<NodeRef>, add_faces: AddFontFaces<'_>) {
        if self.has_published_font_faces.get() {
            return;
        }
        if !self.has_published_font_feature_values.get() {
            *self.feature_values.borrow_mut() = Arc::new(document.map_or_else(Default::default, font_feature_values));
            self.has_published_font_feature_values.set(true);
        }

        let mut table = FontFaceTable::default();
        add_faces(&mut table);
        self.font_faces.borrow_mut().snapshot = Arc::new(FontFaceSnapshot::new(
            self.environment_generation.get(),
            table,
            self.feature_values.borrow().clone(),
        ));
        self.has_published_font_faces.set(true);
    }

    /// Publishes the faces to the style engine of `document`, unless it has those of the current font environment
    /// generation already.
    pub fn publish_to_style_engine(&self, cx: impl OnMainThread, document: &NodeCell, add_faces: AddFontFaces<'_>) {
        let document = crate::dom::bindings::node(cx, document);
        let generation = self.environment_generation.get();
        let published_generation = &host_of(document).engine_memo().published_font_environment_generation;
        if published_generation.replace(generation) != generation {
            self.publish_font_faces_if_needed(Some(document), add_faces);
            let font_faces = self.font_faces.borrow().clone();
            queue(
                host_of(document),
                EngineWrite::PublishFontFaces {
                    feature_values_shadow_scopes: font_faces.snapshot.feature_values_shadow_scopes(),
                    font_faces,
                },
            );
        }
    }

    /// Forgets the font feature values that are declared for some families.
    pub fn forget_font_feature_values_of(
        &self,
        cx: impl OnMainThread,
        document: &NodeCell,
        families: &[Utf16FlyString],
    ) {
        let main_thread = &mut MainThread::of(cx);
        if families.is_empty() {
            return;
        }
        let document = crate::dom::bindings::node(cx, document);
        // NB: A style update resolves fonts, and publishes the feature values for the current font environment
        //     generation. One that a geometry read deferred becomes a part of the next one, so that it does not publish
        //     feature values that are changing for the generation they have changed by.
        if !document.document_core().has_flown_style_update() {
            super::sheet_input::join_deferred_style_change_event_to_next_update(document);
        }
        self.has_published_font_feature_values.set(false);
        for family in families {
            self.clear_computed_font_cache(main_thread, document, family);
        }
    }

    /// Forgets the cascades of the requests that name a family, and has the elements that use them resolve again.
    fn clear_computed_font_cache(&self, main_thread: &mut MainThread<'_>, document: NodeRef, family: &Utf16FlyString) {
        let generation = self.bump_environment_generation(Some(document));
        // The forgotten cascades of the requests that only name the family through a generic one.
        let mut font_lists = Vec::new();
        self.memo().forget_matching(generation, |request, font_list| {
            if generic_font_uses_feature_values_for_family(request, family) {
                font_lists.push(font_list.clone());
                return true;
            }
            names_any_family(request, std::slice::from_ref(family))
        });
        self.record_font_input_changes(
            main_thread,
            document,
            FontInputChanges {
                families: vec![family.to_utf16().into()],
                font_lists,
            },
        );
    }

    /// Whether changes to the font faces of a font computer are collected, until its outermost batch of them ends.
    pub fn is_in_font_face_change_batch(&self) -> bool {
        self.font_face_change_batch_depth.get() > 0
    }

    pub fn begin_font_face_change_batch(&self) {
        self.font_face_change_batch_depth
            .set(self.font_face_change_batch_depth.get() + 1);
    }

    pub fn end_font_face_change_batch(
        &self,
        cx: impl OnMainThread,
        document: Option<&NodeCell>,
        add_faces: AddFontFaces<'_>,
    ) {
        let main_thread = &mut MainThread::of(cx);
        let depth = self.font_face_change_batch_depth.get();
        assert!(depth > 0);
        self.font_face_change_batch_depth.set(depth - 1);
        if depth > 1 {
            return;
        }
        let families = self.batched_font_face_change_families.take();
        if !families.is_empty() {
            self.invalidate_changed_font_cascades(main_thread, cx, document, &families, add_faces);
        }
    }

    /// Takes in that the faces of a family changed.
    pub fn did_load_font(
        &self,
        cx: impl OnMainThread,
        document: Option<&NodeCell>,
        family: &Utf16FlyString,
        add_faces: AddFontFaces<'_>,
    ) {
        let main_thread = &mut MainThread::of(cx);
        if self.is_in_font_face_change_batch() {
            let mut families = self.batched_font_face_change_families.borrow_mut();
            if !families
                .iter()
                .any(|existing| existing.to_utf16().eq_ignore_ascii_case_utf16(&family.to_utf16()))
            {
                families.push(family.clone());
            }
            return;
        }
        self.invalidate_changed_font_cascades(main_thread, cx, document, std::slice::from_ref(family), add_faces);
    }

    fn invalidate_changed_font_cascades(
        &self,
        main_thread: &mut MainThread<'_>,
        cx: impl OnMainThread,
        document: Option<&NodeCell>,
        families: &[Utf16FlyString],
        add_faces: AddFontFaces<'_>,
    ) {
        let document = document.map(|document| crate::dom::bindings::node(cx, document));
        let generation = self.bump_environment_generation(document);
        let memo = self.memo();
        if !memo.begin_change(generation, families) {
            return;
        }

        self.publish_font_faces_if_needed(document, add_faces);
        let changed = memo.update_changed_cascades(&self.snapshot(), families, document.is_some());
        let Some(document) = document else {
            return;
        };
        let mut font_lists = Vec::new();
        let mut loaded_face_fills = Vec::new();
        for change in changed {
            match change {
                ChangedCascade::Invalidated(font_list) => font_lists.push(font_list),
                ChangedCascade::Filled { font_list, resolved } => {
                    loaded_face_fills.push(LoadedFaceFill { font_list, resolved });
                }
            }
        }
        if !loaded_face_fills.is_empty() {
            self.fill_loaded_font_faces(main_thread, document, loaded_face_fills);
        }
        if !font_lists.is_empty() {
            self.record_font_input_changes(
                main_thread,
                document,
                FontInputChanges {
                    families: Vec::new(),
                    font_lists,
                },
            );
        }
    }

    // Has the style engine record an input change for every element whose style uses a font that resolves differently
    // now: one whose font-family names one of the families, or whose cascade is one of the font lists. Beside a style
    // transaction that flew, the elements are found once its drain has installed the styles it computed.
    fn record_font_input_changes(
        &self,
        main_thread: &mut MainThread<'_>,
        document: NodeRef,
        mut changes: FontInputChanges,
    ) {
        if document.document_core().has_flown_style_update() {
            let mut beside = self.beside_flown_transaction.borrow_mut();
            let stashed = &mut beside.get_or_insert_default().changes;
            stashed.families.append(&mut changes.families);
            stashed.font_lists.append(&mut changes.font_lists);
            return;
        }
        prepare_font_style_inputs(main_thread, document);
        // NB: The engine compares the lists by address only: a record that holds a list keeps it alive.
        host_of(document).queue_change(ArenaChange::Style(StyleChange::RecordFontInputChanges {
            families: changes.families.into(),
            font_lists: changes.font_lists.iter().map(address_of_font_list).collect(),
        }));
    }

    // Fills the faces that loaded into the cascades that waited on them. The style engine fills the frozen cascades in,
    // in order with the other changes to the document's render state, and computes again only the styles that read the
    // metrics of a filled cascade's first available font; every other style keeps its record, and the boxes whose text a
    // filled cascade renders lay out again.
    fn fill_loaded_font_faces(
        &self,
        main_thread: &mut MainThread<'_>,
        document: NodeRef,
        mut loaded_face_fills: Vec<LoadedFaceFill>,
    ) {
        if document.document_core().has_flown_style_update() {
            self.beside_flown_transaction
                .borrow_mut()
                .get_or_insert_default()
                .loaded_face_fills
                .append(&mut loaded_face_fills);
            return;
        }
        prepare_font_style_inputs(main_thread, document);
        let host = host_of(document);
        let filled_font_lists: Box<[u64]> = loaded_face_fills
            .iter()
            .map(|fill| address_of_font_list(&fill.font_list))
            .collect();
        let (font_lists, fills): (Vec<_>, _) = loaded_face_fills
            .iter()
            .filter_map(|fill| {
                let font_list = address_of_font_list(&fill.font_list);
                Some((
                    font_list,
                    FrozenFontFills::toward(fill.font_list.clone(), &fill.resolved)?,
                ))
            })
            .unzip();
        host.queue_change(ArenaChange::Style(StyleChange::FillLoadedFontFaces {
            fills: LoadedFontFaceFills {
                font_lists: font_lists.into(),
                fills,
            },
        }));
        relayout_users_of_font_lists(host, filled_font_lists);
    }

    /// Takes in the fonts passes resolved against a table older than the document's.
    // NB: A pass resolves against an older table than the memo's only while the one the engine holds is behind.
    pub fn take_in_resolutions_if_engine_is_behind(
        &self,
        cx: impl OnMainThread,
        document: &NodeCell,
        add_faces: AddFontFaces<'_>,
    ) {
        let main_thread = &mut MainThread::of(cx);
        let host = host_of(crate::dom::bindings::node(cx, document));
        if host.engine_memo().published_font_environment_generation.get() != self.environment_generation.get() {
            self.take_in_resolutions_against_older_tables(main_thread, cx, document, add_faces);
        }
    }

    fn take_in_resolutions_against_older_tables(
        &self,
        main_thread: &mut MainThread<'_>,
        cx: impl OnMainThread,
        document: &NodeCell,
        add_faces: AddFontFaces<'_>,
    ) {
        // A style pass resolved fonts against the table the engine was last given, where a change since made that older
        // than the memo, into cascades the memo does not hold. The memo takes in the ones that answer the same now,
        // where it holds none for their requests; the elements holding any other, which answers differently now, waits on
        // a face the memo would no longer find it waiting on, or is not the cascade the memo names for the request, are
        // found here.
        let memo = self.memo();
        if !memo.has_resolutions_against_older_tables() {
            return;
        }
        let document = crate::dom::bindings::node(cx, document);
        self.publish_font_faces_if_needed(Some(document), add_faces);
        let font_lists = memo.adopt_resolutions_against_older_tables(&self.snapshot());
        if !font_lists.is_empty() {
            self.record_font_input_changes(
                main_thread,
                document,
                FontInputChanges {
                    families: Vec::new(),
                    font_lists,
                },
            );
        }
    }

    /// Takes in that the style update that flew has been drained, so the styles it computed are the elements' own.
    pub fn did_end_flown_style_drain(&self, cx: impl OnMainThread, document: &NodeCell, add_faces: AddFontFaces<'_>) {
        let main_thread = &mut MainThread::of(cx);
        self.take_in_resolutions_against_older_tables(main_thread, cx, document, add_faces);
        let Some(beside) = self.beside_flown_transaction.take() else {
            return;
        };
        let document = crate::dom::bindings::node(cx, document);
        if !beside.loaded_face_fills.is_empty() {
            self.fill_loaded_font_faces(main_thread, document, beside.loaded_face_fills);
        }
        if !beside.changes.is_empty() {
            self.record_font_input_changes(main_thread, document, beside.changes);
        }
    }
}

fn address_of_font_list(font_list: &Arc<FrozenFontList>) -> u64 {
    Arc::as_ptr(font_list).addr() as u64
}

// These are style inputs like any other: a caller that can update style flushes the transaction a geometry read deferred
// before them, and otherwise they join it. The first one asks for a frame.
fn prepare_font_style_inputs(_main_thread: &mut MainThread<'_>, document: NodeRef) {
    request_frame_for_first_non_replayable_input(host_of(document), document);
}

/// What the `@font-feature-values` and `@font-palette-values` rules of the tree scope of `document` declare, and of each
/// shadow tree scope that declares any itself.
fn font_feature_values(document: NodeRef) -> FontFeatureValuesByScope {
    let mut feature_values = FontFeatureValuesByScope::default();
    // FIXME: We only account for Author stylesheets here, we should also account for UserAgent and User
    let mut add_declared_in = |scope: NodeRef, enclosing: &dyn Fn() -> Box<[TreeScopeID]>| {
        let mut declarations = Vec::new();
        for_each_sheet(scope, FfiScopeSheets::Active, &mut |sheet| {
            add_declared_font_feature_values(sheet, &mut declarations);
        });
        if !declarations.is_empty() {
            feature_values.insert(
                TreeScopeID(style_engine_tree_scope(scope)),
                FontFeatureValuesScope {
                    enclosing: enclosing(),
                    declarations,
                },
            );
        }
    };
    add_declared_in(document, &|| [].into());
    for shadow_root in shadow_roots(document) {
        add_declared_in(shadow_root, &|| {
            let mut enclosing = Vec::new();
            let mut host = shadow_root.host();
            while let Some(element) = host {
                let root = element.root();
                let scope = if root.is_shadow_root() && !crate::dom::slots::uses_document_style_sheets(root) {
                    root
                } else {
                    document
                };
                enclosing.push(TreeScopeID(style_engine_tree_scope(scope)));
                host = root.is_shadow_root().then(|| root.host()).flatten();
            }
            enclosing.into()
        });
    }
    feature_values
}

/// Adds what the effective `@font-feature-values` and `@font-palette-values` rules of a sheet, and of the enabled ones it
/// imports, declare in a tree scope, after what was added for the scope before.
fn add_declared_font_feature_values(sheet: &NativeStyleSheet, declarations: &mut Vec<FontFeatureValuesDeclaration>) {
    let is_enabled = |imported: &NativeStyleSheet| !imported.flag(NativeStyleSheetFlag::Disabled);
    let preorder = FfiRuleTraversalOrder::Preorder;
    sheet.visit_effective_rule_data_with_imports(preorder, &[], &is_enabled, &mut |rule, _, _| {
        declarations.push(match rule.rule_type() {
            NativeRuleType::FontFeatureValues => FontFeatureValuesDeclaration::FeatureValues(
                rule.font_feature_values()
                    .expect("an @font-feature-values rule has values"),
            ),
            NativeRuleType::FontPaletteValues => {
                FontFeatureValuesDeclaration::Palette(DeclaredFontPaletteValues::of(rule))
            }
            _ => return,
        });
    });
}
