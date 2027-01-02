/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The font computers of documents and workers: the faces of a font source as font matching files them, their loads,
//! and what of them font resolution reads.
//!
//! The document holds the cell of its font computer, and the objects of its global scope that of a worker. Only their
//! thread uses it. What it publishes for the style passes of other threads is in its FontComputerState.

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use ak::Utf16FlyString;
use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, MarkedVec, Trace, Visitor, Vm};
use libsnapshot_rust::SnapshotInParts;
use libweb_rust::dom::bindings::{self as dom_bindings, OnMainThreadByContract, ScriptHook};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::fonts::{
    FontComputerHooks, FontComputerState, FontFaceKey, FontFaceRuleId, FontFaceTable, FontLoadKey, FontRule,
    LoadableFontSource, PublishedFontFaces, effective_font_face_rules, font_rules, font_rules_of_rule,
};
use libweb_rust::sheet_input::{
    FfiSheetFontsChange, flush_deferred_style_change_event_of, flush_deferred_style_change_events,
    install_sheet_fonts_change_handler,
};
use libweb_rust::{NativeRule, NativeStyleSheet};
use libwebcommon_rust::referrer_policy::ReferrerPolicy;

use super::font_face::{CssConnectionRef, FontFace};
use super::font_face_set::FontFaceSet;
use super::font_loader::{FontLoader, FontLoaderRef};
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::global_object::{window_from_global_object, worker_global_scope_from_global_object};
use crate::bindings::interface::Ref;
use crate::bindings::world::on_main_thread;
use crate::dom::document::{CppDocument, document_from};
use crate::html::window_or_worker_global_scope::global_scope_objects;

// https://drafts.csswg.org/css-font-loading/#font-source
#[derive(Trace)]
enum FontSource {
    Document(CppDocument),
    Worker(CppEnvironmentSettingsObject),
}

/// The faces of a font source by the key that matching selects them by, each in order of definition.
#[derive(Default, SnapshotInParts)]
struct FontFaces(#[snapshot(refused = "a web font")] BTreeMap<FontFaceKey, Vec<Ref<FontFace>>>);

// SAFETY: Visits every face.
unsafe impl Trace for FontFaces {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.0.values().for_each(|font_faces| font_faces.trace(visitor));
    }
}

/// The faces that are connected to an @font-face rule.
#[derive(Default, SnapshotInParts)]
struct ConnectedFontFaces(#[snapshot(refused = "a web font")] BTreeMap<FontFaceRuleId, Ref<FontFace>>);

// SAFETY: Visits every face.
unsafe impl Trace for ConnectedFontFaces {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.0.values().for_each(|font_face| font_face.trace(visitor));
    }
}

#[derive(Default, SnapshotInParts)]
struct FontLoaders(#[snapshot(refused = "a web font")] BTreeMap<FontLoadKey, FontLoaderRef>);

// SAFETY: Visits every loader.
unsafe impl Trace for FontLoaders {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.0.values().for_each(|loader| loader.trace(visitor));
    }
}

#[derive(SnapshotInParts, Trace)]
pub(crate) struct FontComputer {
    #[snapshot(made_again = "with the document")]
    source: FontSource,
    #[snapshot(made_again = "with the document, and no script has seen it")]
    fonts: Ref<FontFaceSet>,
    #[snapshot(refused = "document.fonts")]
    script_has_seen_the_fonts: Cell<bool>,
    #[snapshot(in_parts)]
    font_faces: GcRefCell<FontFaces>,
    #[snapshot(in_parts)]
    connected_font_faces: GcRefCell<ConnectedFontFaces>,
    #[snapshot(in_parts)]
    loaders: GcRefCell<FontLoaders>,
    #[gc(untraced)]
    #[snapshot(made_again = "as style runs again")]
    state: FontComputerState,
    #[snapshot(made_again = "as the page is painted")]
    has_completed_initial_paint: Cell<bool>,
    #[snapshot(made_again = "as the page is painted")]
    initial_paint_had_pending_fonts: Cell<bool>,
}

static FONT_COMPUTER_CLASS: EmbedderClass<FontComputer> =
    EmbedderClass::new("FontComputer").traced_on_owner_thread_only();

impl EmbedderValue for FontComputer {
    const CLASS: &'static EmbedderClass<Self> = &FONT_COMPUTER_CLASS;
}

pub(crate) type FontComputerRef = Gc<EmbedderCell<FontComputer>>;

impl FontComputer {
    pub(crate) fn has_completed_initial_paint(&self) -> bool {
        self.has_completed_initial_paint.get()
    }

    pub(crate) fn initial_paint_had_pending_fonts(&self) -> bool {
        self.initial_paint_had_pending_fonts.get()
    }

    fn create(vm: &Vm, source: FontSource, environment: &CppEnvironmentSettingsObject) -> FontComputerRef {
        // NB: The set is created in the principal realm of the settings object, as script of every world shares it.
        let fonts = FontFaceSet::create(vm, environment.realm(), environment.clone());
        FONT_COMPUTER_CLASS.allocate(vm, |_| Self {
            source,
            fonts,
            script_has_seen_the_fonts: Cell::new(false),
            font_faces: GcRefCell::default(),
            connected_font_faces: GcRefCell::default(),
            loaders: GcRefCell::default(),
            state: FontComputerState::default(),
            has_completed_initial_paint: Cell::new(false),
            initial_paint_had_pending_fonts: Cell::new(false),
        })
    }

    pub(crate) fn document(&self) -> Option<&CppDocument> {
        match &self.source {
            FontSource::Document(document) => Some(document),
            FontSource::Worker(_) => None,
        }
    }

    pub(crate) fn relevant_settings_object(&self) -> CppEnvironmentSettingsObject {
        match &self.source {
            FontSource::Document(document) => document.relevant_settings_object(),
            FontSource::Worker(settings_object) => settings_object.clone(),
        }
    }

    pub(crate) fn fonts(&self) -> Ref<FontFaceSet> {
        self.fonts
    }

    pub(crate) fn fonts_for_script(&self) -> Ref<FontFaceSet> {
        self.script_has_seen_the_fonts.set(true);
        self.fonts
    }

    pub(crate) fn environment_generation(&self) -> u64 {
        self.state.environment_generation()
    }

    fn document_cell(&self) -> Option<&NodeCell> {
        self.document().map(CppDocument::cell)
    }

    fn add_font_faces(&self, table: &mut FontFaceTable) {
        for (key, font_faces) in &self.font_faces.borrow().0 {
            let group = table.add_group(key);
            // https://drafts.csswg.org/css-fonts-4/#font-style-matching
            // Try the faces of a composite face in reverse order of definition.
            for font_face in font_faces.iter().rev() {
                font_face.add_to_group(group);
            }
        }
    }

    pub(crate) fn published_font_faces(&self, vm: &Vm) -> PublishedFontFaces {
        self.state
            .published_font_faces(on_main_thread(vm), self.document_cell(), &|table| {
                self.add_font_faces(table);
            })
    }

    /// Settles a style change that a geometry read put off, before script, or a font that loaded, changes the fonts.
    pub(crate) fn flush_deferred_style_change_event(&self, vm: &Vm) {
        if let Some(document) = self.document_cell() {
            flush_deferred_style_change_event_of(on_main_thread(vm), document);
        }
    }

    /// Takes in that what the faces of a family answer changed.
    pub(crate) fn did_load_font(&self, vm: &Vm, family: &Utf16FlyString) {
        self.state
            .did_load_font(on_main_thread(vm), self.document_cell(), family, &|table| {
                self.add_font_faces(table);
            });
    }

    /// Has the styles that use the faces that `change` changes resolve their fonts again once, after all of it.
    fn with_font_face_change_batch(&self, vm: &Vm, change: impl FnOnce()) {
        self.state.begin_font_face_change_batch();
        change();
        self.state
            .end_font_face_change_batch(on_main_thread(vm), self.document_cell(), &|table| {
                self.add_font_faces(table);
            });
    }

    pub(crate) fn register_font_face(&self, vm: &Vm, font_face: Ref<FontFace>) {
        assert!(font_face.should_be_registered_with_font_computer());

        let has_other_faces = {
            let mut groups = self.font_faces.borrow_mut(vm);
            let font_faces = groups.0.entry(font_face.matching_key()).or_default();
            if font_faces.contains(&font_face) {
                return;
            }
            font_faces.push(font_face);
            font_faces.len() > 1
        };
        // Editing a matching descriptor can return an earlier face to a group that already has a later one.
        // Loading a sheet synchronizes the whole batch once every face has joined the font source.
        if has_other_faces && self.document().is_some() && !self.state.is_in_font_face_change_batch() {
            self.fonts.synchronize_css_connected_font_order(vm);
        }
        self.did_load_font(vm, &font_face.family_name());
    }

    pub(crate) fn unregister_font_face(&self, vm: &Vm, font_face: Ref<FontFace>) {
        assert!(font_face.should_be_registered_with_font_computer());

        let key = font_face.matching_key();
        {
            let mut groups = self.font_faces.borrow_mut(vm);
            if let Some(font_faces) = groups.0.get_mut(&key) {
                font_faces.retain(|entry| *entry != font_face);
                if font_faces.is_empty() {
                    groups.0.remove(&key);
                }
            }
        }
        self.did_load_font(vm, &font_face.family_name());
    }

    pub(crate) fn synchronize_font_face_order(&self, vm: &Vm, font_source_order: &MarkedVec<'_, Ref<FontFace>>) {
        self.with_font_face_change_batch(vm, || {
            let mut positions = HashMap::new();
            for (position, font_face) in font_source_order.values().iter().enumerate() {
                positions.insert(font_face.id(), position);
            }
            let position = |font_face: &Ref<FontFace>| positions.get(&font_face.id()).copied().unwrap_or(usize::MAX);
            let mut changed_families = Vec::new();
            for font_faces in self.font_faces.borrow_mut(vm).0.values_mut() {
                if font_faces.len() < 2 {
                    continue;
                }
                if font_faces.is_sorted_by_key(position) {
                    continue;
                }
                font_faces.sort_by_key(position);
                changed_families.push(font_faces[0].family_name());
            }
            for family in &changed_families {
                self.did_load_font(vm, family);
            }
        });
    }

    /// The load of `sources`, which are those of the rule that `connection` names, if any, for `font_face`, which is told
    /// once it completes.
    pub(crate) fn load_font_face(
        this: FontComputerRef,
        vm: &Vm,
        sources: &Rc<[LoadableFontSource]>,
        connection: Option<CssConnectionRef>,
        font_face: Ref<FontFace>,
    ) -> Option<FontLoaderRef> {
        if sources.is_empty() {
            font_face.did_load_sources(vm, None);
            return None;
        }

        let base_url = connection
            .map(|connection| connection.sheet().style_resource_base_url(on_main_thread(vm)))
            .filter(|base_url| !base_url.is_empty())
            .unwrap_or_else(|| this.relevant_settings_object().api_base_url().as_str().to_owned());
        let referrer_policy = connection.map(|connection| {
            let source = connection.sheet().source();
            source.fetched_referrer_policy.unwrap_or(ReferrerPolicy::EmptyString)
        });
        let key = FontLoadKey::new(sources, &base_url, referrer_policy);

        // NB: A loader that has settled answers a new subscriber at once, which can load further faces and so add to
        //     the map, so nothing of the map is read past this.
        let existing_loader = this.loaders.borrow().0.get(&key).copied();
        if let Some(loader) = existing_loader {
            loader.subscribe(vm, font_face);
            return Some(loader);
        }

        let loader = FontLoader::create(vm, this, connection, sources.clone(), font_face);
        this.loaders.borrow_mut(vm).0.insert(key, loader);
        Some(loader)
    }

    pub(crate) fn connected_font_face(&self, rule: FontFaceRuleId) -> Option<Ref<FontFace>> {
        self.connected_font_faces.borrow().0.get(&rule).copied()
    }

    pub(crate) fn set_connected_font_face(&self, vm: &Vm, rule: FontFaceRuleId, font_face: Ref<FontFace>) {
        let previous = self.connected_font_faces.borrow_mut(vm).0.insert(rule, font_face);
        assert!(previous.is_none(), "a rule connects one font face");
    }

    pub(crate) fn remove_connected_font_face(&self, vm: &Vm, rule: FontFaceRuleId) {
        self.connected_font_faces.borrow_mut(vm).0.remove(&rule);
    }

    pub(crate) fn load_fonts_from_sheet(&self, vm: &Vm, sheet: &NativeStyleSheet) {
        self.with_font_face_change_batch(vm, || {
            let effective_font_rules = effective_font_face_rules(sheet);
            for rule in font_rules(sheet) {
                let FontRule::FontFace { id, descriptors } = rule else {
                    continue;
                };
                let should_be_css_connected = effective_font_rules.contains(&id.rule) && descriptors.are_valid();
                let connected_font_face = self.connected_font_face(id);
                if !should_be_css_connected {
                    if let Some(font_face) = connected_font_face {
                        font_face.disconnect_from_css_rule(vm);
                    }
                    continue;
                }

                if connected_font_face.is_some() {
                    continue;
                }

                // https://drafts.csswg.org/css-font-loading/#font-face-css-connection
                // A CSS @font-face rule automatically defines a corresponding FontFace object, which is automatically
                // placed in the document's font source when the rule is parsed. This FontFace object is CSS-connected.
                self.connect_font_face(vm, sheet, id, &descriptors);
            }

            self.fonts.synchronize_css_connected_font_order(vm);
        });
    }

    /// Creates the FontFace of an @font-face rule of `sheet`, and places it in the font source.
    pub(crate) fn connect_font_face(
        &self,
        vm: &Vm,
        sheet: &NativeStyleSheet,
        rule: FontFaceRuleId,
        descriptors: &libweb_rust::fonts::FontFaceRuleDescriptors,
    ) {
        let font_face = FontFace::create_css_connected(vm, self.relevant_settings_object(), sheet, rule, descriptors);
        self.set_connected_font_face(vm, rule, font_face);
        self.fonts.add_css_connected_font(vm, font_face);
    }

    fn unload_fonts_from_sheet(&self, vm: &Vm, sheet: &NativeStyleSheet) {
        // https://drafts.csswg.org/css-font-loading/#font-face-css-connection
        // If a @font-face rule is removed from the document, its connected FontFace object is no longer CSS-connected.
        self.with_font_face_change_batch(vm, || {
            for rule in font_rules(sheet) {
                if let FontRule::FontFace { id, .. } = rule
                    && let Some(font_face) = self.connected_font_face(id)
                {
                    font_face.disconnect_from_css_rule(vm);
                }
            }
        });
    }

    pub(crate) fn forget_font_feature_values_of(&self, vm: &Vm, families: &[Utf16FlyString]) {
        let document = self.document_cell().expect("only documents have style sheets");
        self.state
            .forget_font_feature_values_of(on_main_thread(vm), document, families);
    }

    /// https://drafts.csswg.org/css-font-loading/#fontfaceset-pending-on-the-environment
    pub(crate) fn set_fonts_are_pending_on_the_environment(&self, vm: &Vm, is_pending: bool) {
        self.fonts.set_is_pending_on_the_environment(vm, is_pending);
    }

    pub(crate) fn should_defer_initial_paint(&self) -> bool {
        if self.has_completed_initial_paint.get() {
            return false;
        }
        let mut has_pending_fonts = false;
        // OPTIMIZATION: Finish cache lookups and decode cache-resident fonts before the first paint. A cache miss
        //               releases this wait before any network activity; subsequent paints use the font display timeline.
        for font_face in self.font_faces.borrow().0.values().flatten() {
            if font_face.is_pending_rendering_from_cache() {
                return true;
            }
            has_pending_fonts |= font_face.has_pending_rendering();
        }
        self.initial_paint_had_pending_fonts.set(has_pending_fonts);
        self.has_completed_initial_paint.set(true);
        false
    }
}

/// The font computer of the font source of the global object of a settings object, if it has one.
// NB: The settings object only finds the global object and the fonts of the realm, which every world shares.
pub(crate) fn font_computer_for_font_source(
    vm: &Vm,
    settings_object: &CppEnvironmentSettingsObject,
) -> Option<FontComputerRef> {
    let realm = settings_object.realm();
    let objects = global_scope_objects(vm, realm);
    if let Some(font_computer) = objects.worker_font_computer.get() {
        return Some(font_computer);
    }
    if let Some(window) = window_from_global_object(realm.global_object()) {
        return Some(window.associated_document().font_computer());
    }
    worker_global_scope_from_global_object(realm.global_object())?;
    let font_computer = FontComputer::create(vm, FontSource::Worker(settings_object.clone()), settings_object);
    // NB: A worker has no document to wait for, so its font source is never pending on the environment.
    font_computer.fonts.set_is_pending_on_the_environment(vm, false);
    objects.worker_font_computer.set(Some(font_computer));
    Some(font_computer)
}

/// The document whose fonts the @font-face rules of `sheet` add to.
pub(crate) fn owning_document_of_sheet(vm: &Vm, sheet: &NativeStyleSheet) -> Option<CppDocument> {
    // SAFETY: The document is live, and the CppDocument is what holds it from here on.
    unsafe {
        let document = sheet.owning_document_cell(on_main_thread(vm))?;
        Some(CppDocument::from_raw(core::ptr::from_ref(document).cast_mut().cast()))
    }
}

pub(crate) fn font_computer_of_sheet(vm: &Vm, sheet: &NativeStyleSheet) -> Option<FontComputerRef> {
    Some(owning_document_of_sheet(vm, sheet)?.font_computer())
}

// An @font-feature-values rule reaches the elements of every tree scope that owns its sheet, where an @font-face rule
// only reaches the document's font source. So whoever owns the sheet, what was built from its feature values is
// forgotten when the sheet comes, goes or changes.
fn forget_font_feature_values(vm: &Vm, sheet: &NativeStyleSheet) {
    let Some(font_computer) = font_computer_of_sheet(vm, sheet) else {
        return;
    };
    let mut families = Vec::new();
    for rule in font_rules(sheet) {
        if let FontRule::FontValues(mut declared) = rule {
            families.append(&mut declared);
        }
    }
    font_computer.forget_font_feature_values_of(vm, &families);
}

// The feature values of a sheet apply only while the sheets that import it are enabled.
fn forget_font_feature_values_of_import_graph(vm: &Vm, sheet: &NativeStyleSheet) {
    forget_font_feature_values(vm, sheet);
    sheet.for_each_loaded_import(|imported| forget_font_feature_values_of_import_graph(vm, imported));
}

// https://drafts.csswg.org/css-font-loading/#document-font-face-set
// As @font-face rules are added or removed from a stylesheet, or stylesheets containing @font-face rules are added or
// removed, the corresponding CSS-connected FontFace objects must be added or removed from the document's font source,
// and maintain this ordering.
pub(crate) fn synchronize_fonts_after_rule_change(vm: &Vm, sheet: &NativeStyleSheet) {
    forget_font_feature_values(vm, sheet);
    if sheet.is_owned_by_a_document(on_main_thread(vm))
        && let Some(font_computer) = font_computer_of_sheet(vm, sheet)
    {
        font_computer.load_fonts_from_sheet(vm, sheet);
    }
}

fn reload_fonts_after_media_query_change(vm: &Vm, sheet: &NativeStyleSheet) {
    synchronize_fonts_after_rule_change(vm, sheet);
    // Media evaluation covers the native import graph, but CSS-connected FontFace objects
    // still belong to each loaded sheet's document state.
    sheet.for_each_loaded_import(|imported| reload_fonts_after_media_query_change(vm, imported));
}

fn disconnect_font_rules(vm: &Vm, sheet: &NativeStyleSheet, rules: Vec<FontRule>) {
    if rules.is_empty() {
        return;
    }
    let Some(font_computer) = font_computer_of_sheet(vm, sheet) else {
        return;
    };
    for rule in rules {
        match rule {
            FontRule::FontFace { id, .. } => {
                if let Some(font_face) = font_computer.connected_font_face(id) {
                    font_face.disconnect_from_css_rule(vm);
                }
            }
            // NB: A rule is disconnected before it leaves the sheet, so the sheet still declares its feature values.
            FontRule::FontValues(families) => font_computer.forget_font_feature_values_of(vm, &families),
        }
    }
}

/// Disconnects the faces of `rule` and of those inside it, which leaves `sheet`.
pub(crate) fn disconnect_font_faces_in_rule(vm: &Vm, sheet: &NativeStyleSheet, rule: &NativeRule) {
    flush_deferred_style_change_events(on_main_thread(vm), sheet);
    disconnect_font_rules(vm, sheet, font_rules_of_rule(sheet, rule));
}

/// Disconnects the font faces of every rule of `sheet`.
pub(crate) fn disconnect_font_faces_in_sheet(vm: &Vm, sheet: &NativeStyleSheet) {
    flush_deferred_style_change_events(on_main_thread(vm), sheet);
    disconnect_font_rules(vm, sheet, font_rules(sheet));
}

/// A new font computer of `document`, whose relevant settings object is `settings_object`.
#[unsafe(no_mangle)]
pub extern "C" fn web_css_font_computer_create(
    document: &LentCppCell<cpp_class::Document>,
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
) -> *mut c_void {
    install_sheet_fonts_change_handler(sheet_fonts_changed);
    let settings_object = CppEnvironmentSettingsObject::from_lent(settings_object);
    let source = FontSource::Document(CppDocument::from_lent(document));
    FontComputer::create(document.vm(), source, &settings_object)
        .as_ptr()
        .cast()
}

/// The font computer of `document`, a node that is one.
fn font_computer_of(document: &NodeCell) -> FontComputerRef {
    document_from(dom_bindings::node_document(main_thread(), document)).font_computer()
}

pub(crate) const HOOKS: FontComputerHooks = FontComputerHooks {
    publish: |document| {
        let font_computer = font_computer_of(document);
        font_computer
            .state
            .publish_to_style_engine(main_thread(), document, &|table| font_computer.add_font_faces(table));
    },
    take_in_resolutions_against_older_tables: |document| {
        let font_computer = font_computer_of(document);
        font_computer
            .state
            .take_in_resolutions_if_engine_is_behind(main_thread(), document, &|table| {
                font_computer.add_font_faces(table);
            });
    },
    did_end_flown_style_drain: |document| {
        let font_computer = font_computer_of(document);
        font_computer
            .state
            .did_end_flown_style_drain(main_thread(), document, &|table| font_computer.add_font_faces(table));
    },
    did_change_environment: |document| {
        font_computer_of(document)
            .fonts
            .did_change_environment(Vm::of_this_thread());
    },
    environment_generation: |document| font_computer_of(document).environment_generation(),
    request_wanted_pending_faces: ScriptHook::new(|| {
        libgfx_rust::font::request_wanted_pending_faces(super::font_face::resolve_pending_face) != 0
    }),
};

#[unsafe(no_mangle)]
pub extern "C" fn web_css_font_computer_should_defer_initial_paint(font_computer: &EmbedderCell<FontComputer>) -> bool {
    font_computer.should_defer_initial_paint()
}

/// How many font faces the FontFaceSet has.
#[unsafe(no_mangle)]
pub extern "C" fn web_css_font_computer_font_face_count(font_computer: &EmbedderCell<FontComputer>) -> usize {
    font_computer.fonts.size()
}

fn main_thread() -> OnMainThreadByContract {
    // SAFETY: The font computer of a document is used on the main thread only.
    unsafe { OnMainThreadByContract::new() }
}

/// Has the font computer of `document`, or of the document that owns `sheet`, take in a change of what the fonts of
/// the document take from style sheets.
fn sheet_fonts_changed(sheet: Option<&NativeStyleSheet>, document: Option<&NodeCell>, change: FfiSheetFontsChange) {
    let vm = Vm::of_this_thread();
    // SAFETY: The document is live.
    let font_computer = document
        .map(|document| unsafe { CppDocument::from_raw(NonNull::from(document).as_ptr().cast()) }.font_computer());
    let font_computer = || font_computer.expect("the change is of the fonts of a document");
    if change == FfiSheetFontsChange::ConnectedFontOrder {
        font_computer().fonts.synchronize_css_connected_font_order(vm);
        return;
    }
    let sheet = sheet.expect("the change is of a style sheet");
    match change {
        FfiSheetFontsChange::Rules => synchronize_fonts_after_rule_change(vm, sheet),
        FfiSheetFontsChange::MediaQueries => reload_fonts_after_media_query_change(vm, sheet),
        FfiSheetFontsChange::Enabled | FfiSheetFontsChange::Disabled => {
            if document.is_some() && sheet.is_owned_by_a_document(on_main_thread(vm)) {
                let font_computer = font_computer();
                if change == FfiSheetFontsChange::Enabled {
                    font_computer.load_fonts_from_sheet(vm, sheet);
                } else {
                    font_computer.unload_fonts_from_sheet(vm, sheet);
                    font_computer.fonts.synchronize_css_connected_font_order(vm);
                }
            }
            forget_font_feature_values_of_import_graph(vm, sheet);
        }
        FfiSheetFontsChange::OwnerAddedLoadingFonts => {
            font_computer().load_fonts_from_sheet(vm, sheet);
            forget_font_feature_values(vm, sheet);
        }
        FfiSheetFontsChange::OwnerRemovedUnloadingFonts => {
            font_computer().unload_fonts_from_sheet(vm, sheet);
            forget_font_feature_values(vm, sheet);
        }
        FfiSheetFontsChange::OwnersChanged => forget_font_feature_values(vm, sheet),
        FfiSheetFontsChange::ConnectedFontOrder => unreachable!("handled above"),
    }
}
