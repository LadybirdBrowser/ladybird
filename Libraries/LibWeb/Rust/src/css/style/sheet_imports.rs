/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The imports of a style sheet, the sheets they load, and how far they are with it.

use super::sheet_input;
use crate::bindings_hooks::bindings_hooks;
use crate::css::rule::NativeRule;
use crate::css::style::sheet_input::flush_deferred_style_change_event;
use crate::css::style_sheet::NativeStyleSheet;
use crate::dom::bindings::OnMainThread;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodeMember;
use crate::dom::node_ref::NodeRef;
use crate::dom::trace::InterfaceObjectRef;
use crate::html::{link, style_element};
use crate::stage::MainThread;
use crate::stage::MayRunScript;
use libgc_api::{Trace, Visitor, WeakImpl};
use libsnapshot_rust::field::AtRest;
use std::cell::Cell;
use std::rc::{Rc, Weak};

use super::scope_sheets::ScopeSheet;

/// How far a style sheet is with its critical subresources, or an import with its style sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LoadingState {
    Unloaded,
    Loading,
    Loaded,
    Error,
}

impl LoadingState {
    pub(crate) fn is_over(self) -> bool {
        matches!(self, Self::Loaded | Self::Error)
    }
}

/// The CSSOM object of a sheet or a rule. Whatever traces the sheet or the rule keeps the object alive. The object
/// holds the sheet or the rule in turn, so without anything else that does it is collected.
#[derive(Default)]
pub(crate) struct CssomObject(Cell<Option<WeakImpl>>);

impl CssomObject {
    fn get(&self) -> Option<InterfaceObjectRef> {
        let object = self.0.take();
        let cell = object.as_ref().and_then(WeakImpl::cell);
        self.0.set(object);
        // SAFETY: Only get_or_create() sets the field, to an object of an interface.
        cell.map(|cell| unsafe { InterfaceObjectRef::from_cell(cell) })
    }

    pub(crate) fn get_or_create(&self, create: impl FnOnce() -> InterfaceObjectRef) -> InterfaceObjectRef {
        self.get().unwrap_or_else(|| {
            let object = create();
            // SAFETY: The object is live, and the bindings run on the thread that owns its heap.
            self.0.set(Some(unsafe { WeakImpl::for_cell(object.cell()) }));
            object
        })
    }
}

impl AtRest for CssomObject {
    fn is_at_rest(&self) -> bool {
        self.get().is_none()
    }
}

// SAFETY: Visits the object.
unsafe impl Trace for CssomObject {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        // SAFETY: Tracing runs while the main thread, which alone sets the field, is stopped.
        if let Some(cell) = unsafe { &*self.0.as_ptr() }.as_ref().and_then(WeakImpl::cell) {
            // SAFETY: The weak reference names a live cell.
            unsafe { visitor.visit_foreign_cell(cell) };
        }
    }
}

pub(crate) struct ImportState {
    rule: Rc<NativeRule>,
    /// The document that the import loads its style sheet for.
    document: NodeMember,
    /// The style sheet that holds the import rule, until the rule leaves it.
    parent: Cell<Weak<NativeStyleSheet>>,
    style_sheet: Cell<Option<ScopeSheet>>,
    loading_state: Cell<LoadingState>,
    cssom_rule: CssomObject,
}

/// An @import rule of a style sheet, which loads the style sheet it names. The style sheet of the rule, the object of
/// the rule and the fetch of the style sheet share it.
#[derive(Clone)]
pub struct StyleSheetImport(Rc<ImportState>);

/// A visitor that keeps the cells it visits where they are, for the slots in a sheet or an import, which several cells
/// can own together.
fn pinning_visitor<'c>(visitor: &mut Visitor<'c>) -> Option<Visitor<'c>> {
    // SAFETY: The visitor is LibGC's, and outlives the visit.
    visitor.as_raw().map(|raw| unsafe { Visitor::from_raw(raw.as_ptr()) })
}

// SAFETY: Visits every cell the import holds. It holds its parent weakly.
unsafe impl Trace for StyleSheetImport {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        let Some(visitor) = &mut pinning_visitor(visitor) else {
            return;
        };
        let state = &*self.0;
        visitor.visit_member(&state.document);
        state.cssom_rule.trace(visitor);
        // SAFETY: Tracing runs while the main thread, which alone sets the field, is stopped.
        if let Some(sheet) = unsafe { &*state.style_sheet.as_ptr() } {
            sheet.trace(visitor);
        }
    }
}

impl StyleSheetImport {
    fn new(rule: Rc<NativeRule>, document: Option<NodeRef>, parent: &NativeStyleSheet) -> Self {
        let state = ImportState {
            rule,
            document: NodeMember::null(),
            parent: Cell::new(Rc::downgrade(&parent.retained())),
            style_sheet: Cell::new(None),
            loading_state: Cell::new(LoadingState::Unloaded),
            cssom_rule: CssomObject::default(),
        };
        state.document.set(document.map(NodeRef::pointer));
        Self(Rc::new(state))
    }

    pub fn rule(&self) -> &Rc<NativeRule> {
        &self.0.rule
    }

    fn document(&self) -> Option<NodeRef> {
        // SAFETY: The import traces its document.
        unsafe { NodeRef::from_member(&self.0.document) }
    }

    /// The style sheet that holds the import rule, until the rule leaves it.
    fn parent(&self) -> Option<Rc<NativeStyleSheet>> {
        let parent = self.0.parent.take();
        self.0.parent.set(parent.clone());
        parent.upgrade().filter(|parent| parent.is_held())
    }

    /// Calls `callback` with the style sheet that holds the import rule, until the rule leaves it.
    pub fn with_parent<R>(&self, callback: impl FnOnce(&NativeStyleSheet) -> R) -> Option<R> {
        self.parent().map(|parent| callback(&parent))
    }

    /// Calls `callback` with the style sheet that the import loaded.
    pub fn with_style_sheet<R>(&self, callback: impl FnOnce(&NativeStyleSheet) -> R) -> Option<R> {
        self.style_sheet().map(|sheet| callback(&sheet))
    }

    /// The style sheet that the import loaded.
    fn style_sheet(&self) -> Option<Rc<NativeStyleSheet>> {
        let sheet = self.0.style_sheet.take();
        let native = sheet.as_ref().map(|sheet| sheet.retained());
        self.0.style_sheet.set(sheet);
        native
    }

    /// The CSSImportRule of the import, which `create` makes the first time.
    pub fn cssom_rule(&self, create: impl FnOnce() -> InterfaceObjectRef) -> InterfaceObjectRef {
        self.0.cssom_rule.get_or_create(create)
    }

    fn set_loading_state(&self, main_thread: &mut MainThread<'_>, state: LoadingState) {
        self.0.loading_state.set(state);
        if state.is_over()
            && let Some(parent) = self.parent()
        {
            report_loading_if_over(main_thread, &parent);
        }
    }

    pub(super) fn fetch(&self, main_thread: &mut MainThread<'_>) {
        let document = self.document().expect("a sheet that imports has a document");
        let parent = self.parent().expect("a new import has a parent");
        if !(bindings_hooks().fetch_a_style_sheet_import)(self, document.cell(), &parent) {
            self.set_loading_state(main_thread, LoadingState::Loaded);
        }
    }

    /// Says that the style sheet of the import starts to load.
    pub fn start_loading(&self) {
        self.0.loading_state.set(LoadingState::Loading);
    }

    /// Gives the import the style sheet it loaded, whose own imports start to load.
    pub fn set_style_sheet(&self, cx: impl OnMainThread, sheet: &NativeStyleSheet) {
        let main_thread = &mut MayRunScript::of(cx);
        if let Some(document) = self.document() {
            flush_deferred_style_change_event(main_thread, document);
        }
        let identity = self.0.rule.identity;
        let parent = self.parent();
        // NB: The sheet has its parent before its own imports start to load, which must not import one that imports
        //     them.
        if let Some(parent) = &parent {
            parent.set_import(identity, Some(sheet.retained()));
        }
        self.0
            .style_sheet
            .set(Some(ScopeSheet::for_document(main_thread, sheet, self.document())));
        sheet.owner_import.set(Rc::downgrade(&self.0));
        if let Some(parent) = &parent {
            for_each_owner(parent, |owner| sheet_input::add_owner(main_thread, sheet, owner));
            // The rules the import brings in arrive now, at the position the import already holds.
            sheet_input::import_loaded(main_thread, parent, self.rule());
        }
        sheet_input::invalidate_owners(main_thread, sheet);
    }

    /// Reports that the import loaded its style sheet, or failed to if it has none.
    pub fn finish_loading(&self, cx: impl OnMainThread) {
        // If we have no critical subresources, or they're loaded already, we can report that immediately.
        let state = self
            .style_sheet()
            .map_or(LoadingState::Error, |sheet| loading_state(&sheet));
        if state.is_over() {
            self.set_loading_state(&mut MainThread::of(cx), state);
        }
    }

    /// Takes the import out of `parent`, whose rules no longer hold the import rule.
    fn detach(&self, main_thread: &mut MainThread<'_>, parent: &NativeStyleSheet) {
        parent.set_import(self.0.rule.identity, None);
        if let Some(sheet) = self.style_sheet() {
            for_each_owner(parent, |owner| sheet_input::remove_owner(main_thread, &sheet, owner));
        }
        self.0.parent.take();
        // NB: Once the import is over, it no longer keeps its parent waiting, which can have reported that it loaded.
        if !self.0.loading_state.get().is_over() {
            report_loading_if_over(main_thread, parent);
        }
    }
}

fn for_each_owner(sheet: &NativeStyleSheet, mut callback: impl FnMut(NodeRef)) {
    let owners = &sheet.engine.owners;
    let mut index = 0;
    while index < owners.len() {
        callback(owners.get(index));
        index += 1;
    }
}

/// How far `sheet` is with its critical subresources, the style sheets it imports.
/// https://html.spec.whatwg.org/multipage/semantics.html#the-style-element:critical-subresources
pub(crate) fn loading_state(sheet: &NativeStyleSheet) -> LoadingState {
    let mut any_failed = false;
    for import in sheet.imports_by_rule.borrow().values() {
        match import.0.loading_state.get() {
            LoadingState::Unloaded | LoadingState::Loading => return LoadingState::Loading,
            LoadingState::Loaded => {}
            LoadingState::Error => any_failed = true,
        }
    }
    if any_failed {
        LoadingState::Error
    } else {
        LoadingState::Loaded
    }
}

/// Tells what owns `sheet` once the sheet loaded its critical subresources, or failed to.
fn report_loading_if_over(main_thread: &mut MainThread<'_>, sheet: &NativeStyleSheet) {
    let state = loading_state(sheet);
    if !state.is_over() {
        return;
    }
    if let Some(import) = sheet.owner_import() {
        return import.set_loading_state(main_thread, state);
    }
    let any_failed = state == LoadingState::Error;
    match sheet.engine.owner_node() {
        Some(owner) if style_element::is_style_element_class(owner.class_id()) => {
            style_element::finished_loading_critical_subresources(main_thread, owner, any_failed);
        }
        Some(owner) if owner.class_id() == NodeClassId::HTMLLinkElement => {
            link::finished_loading_critical_subresources(main_thread, owner, any_failed);
        }
        _ => {}
    }
}

pub(super) fn collect_import(sheet: &NativeStyleSheet, rule: Rc<NativeRule>) -> StyleSheetImport {
    let identity = rule.identity;
    let import = StyleSheetImport::new(rule, sheet.document_for_parsing(), sheet);
    sheet.imports_by_rule.borrow_mut().insert(identity, import.clone());
    import
}

// A fetch can finish immediately, so the sheet must know about every import before the first fetch starts.
pub(super) fn collect_imports(main_thread: &mut MainThread<'_>, sheet: &NativeStyleSheet) {
    let mut imports = Vec::new();
    sheet.visit_import_rules(&mut |_, rule| imports.push(collect_import(sheet, rule.import_rule())));
    for import in imports {
        import.fetch(main_thread);
    }
}

pub(super) fn remove_import(main_thread: &mut MainThread<'_>, sheet: &NativeStyleSheet, rule: &NativeRule) {
    let import = sheet.imports_by_rule.borrow_mut().remove(&rule.identity).unwrap();
    import.detach(main_thread, sheet);
}

impl NativeStyleSheet {
    #[cfg(test)]
    pub(crate) fn attach_import_for_test(&self, rule: Rc<NativeRule>, child: &Rc<NativeStyleSheet>) {
        let import = collect_import(self, rule);
        self.set_import(import.rule().identity, Some(child.clone()));
        child.owner_import.set(Rc::downgrade(&import.0));
    }

    /// The import that loaded this sheet.
    fn owner_import(&self) -> Option<StyleSheetImport> {
        let import = self.owner_import.take();
        self.owner_import.set(import.clone());
        import.upgrade().map(StyleSheetImport)
    }

    /// The owner node of this sheet or, for an imported sheet, which has none, of the sheet at the head of the chain of
    /// sheets that import it.
    pub(super) fn owner_node_of_import_chain(&self) -> Option<NodeRef> {
        match self.parent() {
            Some(parent) => parent.owner_node_of_import_chain(),
            None => self.engine.owner_node(),
        }
    }

    /// Calls `callback` with the import that loaded this sheet.
    pub fn with_owner_import<R>(&self, callback: impl FnOnce(&StyleSheetImport) -> R) -> Option<R> {
        self.owner_import().map(|import| callback(&import))
    }

    /// Calls `callback` with the import of `rule`, an @import rule of this sheet.
    pub fn with_import_of_rule<R>(
        &self,
        rule: &NativeRule,
        callback: impl FnOnce(&StyleSheetImport) -> R,
    ) -> Option<R> {
        let import = self.imports_by_rule.borrow().get(&rule.identity).cloned();
        import.map(|import| callback(&import))
    }
}

// SAFETY: Visits every cell the sheet holds, itself or through its imports. It holds its parent and its owner import
//         weakly.
unsafe impl Trace for NativeStyleSheet {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        let Some(visitor) = &mut pinning_visitor(visitor) else {
            return;
        };
        self.cssom_sheet.trace(visitor);
        self.engine.trace(visitor);
        // SAFETY: Tracing runs while the main thread, which alone changes the map, is stopped.
        for import in unsafe { self.imports_by_rule.try_borrow_unguarded() }
            .into_iter()
            .flat_map(|imports| imports.values())
        {
            import.trace(visitor);
        }
    }
}
