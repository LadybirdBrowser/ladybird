/*
 * Copyright (c) 2024, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2026, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! FontFaceSet, https://drafts.csswg.org/css-font-loading/#fontfaceset

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;
use std::collections::{HashMap, HashSet};

use ak::Utf16String;
use libjs_rust::api::{Array, Gc, GcRefCell, MarkedVec, Object, Realm, RecordedCell, Set, Trace, Value, Vm};
use libweb_rust::dom::bindings::OnMainThread;
use libweb_rust::dom::rendering_pending::{fonts_are_pending_on_the_environment, number_of_loading_fonts_changed};
use libweb_rust::dom::strings::equals_ignoring_ascii_case;
use libweb_rust::fonts::font_face_rules_of_document;
use libweb_rust::typed_om::font_family_names;

use super::font_face::{FontFace, FontFaceLoadStatus};
use super::font_face_set_load_event::FontFaceSetLoadEvent;
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::event_target::CppEventTarget;
use crate::bindings::global_object::window_from_global_object;
use crate::bindings::interface::{
    Ref, Wrappable, allocate, implementation_of, with_temporary_execution_context_and_callbacks,
};
use crate::bindings::promise::{TaskSource, get_promise_for_wait_for_all, queue_a_task};
use crate::bindings::setlike::with_context_of_set;
use crate::bindings::setlike::{Setlike, WorldEntries};
use crate::bindings::world::with_call_context;
use crate::bindings::world::{self, BrandedCallContext, PromiseSteps, StoredPromise, StoredValue, on_main_thread};
use crate::bindings::{Exception, WebIdlResult};
use crate::dom::document::CppDocument;
use crate::dom::event::EventInit;

/// The enumeration FontFaceSetLoadStatus of CSS/FontFaceSet.idl.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum FontFaceSetLoadStatus {
    Loading,
    Loaded,
}

fn take_font_faces<'vm>(vm: &'vm Vm, list: &GcRefCell<Vec<Ref<FontFace>>>) -> MarkedVec<'vm, Ref<FontFace>> {
    let font_faces = MarkedVec::with_capacity(vm, list.borrow().len());
    font_faces.extend_from_slice(&list.borrow());
    list.borrow_mut(vm).clear();
    font_faces
}

// https://drafts.csswg.org/css-font-loading/#fontfaceset
#[derive(Trace)]
pub(crate) struct FontFaceSet {
    event_target: CppEventTarget,
    realm: Gc<Realm>,
    environment: CppEnvironmentSettingsObject,
    this: RecordedCell<Option<Ref<FontFaceSet>>>,

    /// The set entries of this setlike object, in insertion order.
    font_faces: GcRefCell<Vec<Ref<FontFace>>>,
    set_entries: WorldEntries<Set>,

    ready_promise: RecordedCell<Option<StoredPromise>>, // [[ReadyPromise]]
    loading_fonts: GcRefCell<Vec<Ref<FontFace>>>,       // [[LoadingFonts]]
    loaded_fonts: GcRefCell<Vec<Ref<FontFace>>>,        // [[LoadedFonts]]
    failed_fonts: GcRefCell<Vec<Ref<FontFace>>>,        // [[FailedFonts]]

    #[gc(untraced)]
    status: Cell<FontFaceSetLoadStatus>,
    is_pending_on_the_environment: Cell<bool>,
    ready_promise_is_resolved: Cell<bool>,
}

impl Wrappable for FontFaceSet {
    const TRACED_ON_OWNER_THREAD_ONLY: bool = true;
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        Some(self.realm)
    }

    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event_target.as_cpp_parent()
    }
}

impl FontFaceSet {
    pub(crate) fn create(vm: &Vm, realm: Gc<Realm>, environment: CppEnvironmentSettingsObject) -> Ref<Self> {
        let object = allocate(vm, |_| FontFaceSet {
            event_target: CppEventTarget::new(),
            realm,
            environment,
            this: RecordedCell::new(None),
            font_faces: GcRefCell::new(Vec::new()),
            set_entries: WorldEntries::default(),
            ready_promise: RecordedCell::new(None),
            loading_fonts: GcRefCell::new(Vec::new()),
            loaded_fonts: GcRefCell::new(Vec::new()),
            failed_fonts: GcRefCell::new(Vec::new()),
            status: Cell::new(FontFaceSetLoadStatus::Loaded),
            is_pending_on_the_environment: Cell::new(true),
            ready_promise_is_resolved: Cell::new(false),
        });
        object.this.set(Some(object));
        object.event_target.set_owner(object);
        object.ready_promise.set(Some(StoredPromise::create(vm, realm)));
        object
    }

    fn this(&self) -> Ref<Self> {
        self.this.get().expect("a FontFaceSet knows itself once it is created")
    }

    /// The document whose fonts these are, if they are those of one.
    fn document(&self) -> Option<CppDocument> {
        Some(window_from_global_object(self.environment.global_object())?.associated_document())
    }

    /// Settles a style change that a geometry read put off, before script changes the fonts.
    fn flush_deferred_style_change_event(&self, vm: &Vm) {
        if let Some(document) = self.document() {
            document.font_computer().flush_deferred_style_change_event(vm);
        }
    }

    fn ready_promise(&self) -> StoredPromise {
        self.ready_promise.get().expect("a FontFaceSet has a [[ReadyPromise]]")
    }

    pub(crate) fn relevant_settings_object(&self) -> &CppEnvironmentSettingsObject {
        &self.environment
    }

    pub(crate) fn size(&self) -> usize {
        self.font_faces
            .borrow()
            .iter()
            .filter(|font_face| !font_face.is_hidden())
            .count()
    }

    fn did_change_loading_fonts(&self, vm: &Vm) {
        if let Some(document) = self.document()
            && document.font_computer().fonts() == self.this()
        {
            let count = self.loading_fonts.borrow().len();
            number_of_loading_fonts_changed(on_main_thread(vm), document.cell(), count);
        }
    }

    fn update_layout(&self, cx: impl OnMainThread, skip_if_running: bool) {
        if let Some(document) = self.document() {
            libweb_rust::dom::document::update_layout_for_fonts(cx, document.cell(), skip_if_running);
        }
    }

    fn is_still_pending_on_the_environment(&self, vm: &Vm) -> bool {
        let was_pending = self.is_pending_on_the_environment.get();
        self.document().map_or(was_pending, |document| {
            fonts_are_pending_on_the_environment(on_main_thread(vm), document.cell(), was_pending)
        })
    }

    fn entries<'vm>(&self, vm: &'vm Vm) -> MarkedVec<'vm, Ref<FontFace>> {
        let entries = MarkedVec::with_capacity(vm, self.font_faces.borrow().len());
        entries.extend_from_slice(&self.font_faces.borrow());
        entries
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontfaceset-add
    pub(crate) fn add(&self, cx: &BrandedCallContext<'_>, font: Ref<FontFace>) -> WebIdlResult<Ref<FontFaceSet>> {
        // 1. If font is already in the FontFaceSet’s set entries, skip to the last step of this algorithm immediately.
        if self.font_faces.borrow().contains(&font) {
            return Ok(self.this());
        }

        // 2. If font is CSS-connected, throw an InvalidModificationError exception and exit this algorithm immediately.
        if font.is_css_connected() {
            return Err(Exception::dom(
                "InvalidModificationError",
                "Cannot add a CSS-connected FontFace to a FontFaceSet",
            ));
        }

        self.flush_deferred_style_change_event(cx.vm());

        // NB: This method implements steps 3 and 4.
        self.add_css_connected_font(cx.vm(), font);

        // 5. Return the FontFaceSet.
        Ok(self.this())
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontfaceset-add
    pub(crate) fn add_css_connected_font(&self, vm: &Vm, font: Ref<FontFace>) {
        // 3. Add the font argument to the FontFaceSet’s set entries.
        if self.font_faces.borrow().contains(&font) {
            return;
        }

        self.font_faces.borrow_mut(vm).push(font);
        if !font.is_hidden() {
            with_call_context(vm, self.realm, |cx| {
                self.set_entries.for_each_live(vm, |set| {
                    set.set_add(vm, with_context_of_set(cx, set, |cx| font.wrapper(cx)));
                });
            });
        }
        font.did_join_set(vm, self.this());

        // 4. If font’s status attribute is "loading"
        if font.load_status() == FontFaceLoadStatus::Loading {
            self.font_started_loading(vm, font);
        }
    }

    /// Removes the font face of a CSS @font-face rule from the set entries.
    pub(crate) fn remove_css_connected_font(&self, vm: &Vm, font: Ref<FontFace>) {
        self.remove_font_face(vm, font, AllowCSSConnected::Yes);
    }

    /// What every FontFaceSet does when a font in it starts to load, or when a font that is loading joins it.
    pub(crate) fn font_started_loading(&self, vm: &Vm, font: Ref<FontFace>) {
        if font.is_hidden() {
            return;
        }

        // 1. If the FontFaceSet’s [[LoadingFonts]] list is empty, switch the FontFaceSet to loading.
        if self.loading_fonts.borrow().is_empty() {
            self.switch_to_loading(vm);
        }

        // 2. Append font to the FontFaceSet’s [[LoadingFonts]] list.
        self.loading_fonts.borrow_mut(vm).push(font);
        self.did_change_loading_fonts(vm);
    }

    /// What every FontFaceSet does when a font in it loaded, or failed to.
    pub(crate) fn font_finished_loading(&self, vm: &Vm, font: Ref<FontFace>, succeeded: bool) {
        if font.is_hidden() {
            return;
        }

        // 1. Add font face to the FontFaceSet’s [[LoadedFonts]] list, or to its [[FailedFonts]] list.
        let list = if succeeded {
            &self.loaded_fonts
        } else {
            &self.failed_fonts
        };
        list.borrow_mut(vm).push(font);

        // 2. Remove font face from the FontFaceSet’s [[LoadingFonts]] list. If font was the last item in that list
        //    (and so the list is now empty), switch the FontFaceSet to loaded.
        self.loading_fonts.borrow_mut(vm).retain(|entry| *entry != font);
        self.did_change_loading_fonts(vm);
        if self.loading_fonts.borrow().is_empty() {
            self.switch_to_loaded(vm);
        }
    }

    // https://drafts.csswg.org/css-font-loading/#document-font-face-set
    // The FontFaceSet entries for a document's font source must be initially populated with all the CSS-connected
    // FontFace objects from all of the CSS @font-face rules in the document or shadow root CSS style sheets, in
    // document order. As @font-face rules are added or removed, the corresponding objects must be added or removed and
    // maintain this ordering. Any manually-added FontFace objects must be ordered after the CSS-connected ones.
    pub(crate) fn synchronize_css_connected_font_order(&self, vm: &Vm) {
        let font_faces = self.entries(vm);
        let font_faces = font_faces.values();
        if font_faces.len() < 2 {
            return;
        }
        let mut connected_font_faces = HashMap::new();
        for (index, font_face) in font_faces.iter().enumerate() {
            if let Some(identity) = font_face.css_rule_identity() {
                connected_font_faces.insert(identity, index);
            }
        }

        // Every sheet added or removed asks again. Without a face from a rule the walk over their rules finds nothing.
        let mut rule_identities = Vec::new();
        if !connected_font_faces.is_empty() {
            let Some(document) = self.document() else {
                return;
            };
            rule_identities = font_face_rules_of_document(on_main_thread(vm), document.cell());
        }

        let ordered_font_faces = MarkedVec::with_capacity(vm, font_faces.len());
        let mut seen = HashSet::new();
        let mut layer_ranks = HashMap::new();
        for (identity, rank) in rule_identities {
            if let Some(index) = connected_font_faces.get(&identity)
                && seen.insert(font_faces[*index].id())
            {
                let face = &font_faces[*index];
                if let Some(rank) = rank {
                    layer_ranks.insert(face.id(), rank);
                }
                ordered_font_faces.push(*face);
            }
        }
        for font_face in font_faces.iter() {
            if font_face.is_css_connected() && seen.insert(font_face.id()) {
                ordered_font_faces.push(*font_face);
            }
        }
        for font_face in font_faces.iter() {
            if !font_face.is_css_connected() {
                ordered_font_faces.push(*font_face);
            }
        }

        let order_changed = ordered_font_faces.len() != font_faces.len()
            || ordered_font_faces
                .values()
                .iter()
                .zip(font_faces.iter())
                .any(|(ordered, entry)| ordered != entry);
        if order_changed {
            *self.font_faces.borrow_mut(vm) = ordered_font_faces.to_vec();
            with_call_context(vm, self.realm, |cx| {
                self.set_entries.for_each_live(vm, |set| {
                    set.set_clear(vm);
                    with_context_of_set(cx, set, |cx| {
                        for font_face in ordered_font_faces.values().iter() {
                            if !font_face.is_hidden() {
                                set.set_add(vm, font_face.wrapper(cx));
                            }
                        }
                    });
                });
            });
        }
        // Layer precedence affects rendering. FontFaceSet iteration keeps its document order.
        let rank = |font_face: &Ref<FontFace>| layer_ranks.get(&font_face.id()).copied().unwrap_or(usize::MAX);
        let mut positions: Vec<usize> = (0..ordered_font_faces.len()).collect();
        positions.sort_by_key(|position| rank(&ordered_font_faces.values()[*position]));
        let font_source_order = MarkedVec::with_capacity(vm, positions.len());
        for position in positions {
            font_source_order.push(ordered_font_faces.values()[position]);
        }
        if let Some(document) = self.document() {
            document
                .font_computer()
                .synchronize_font_face_order(vm, &font_source_order);
        }
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontfaceset-delete
    pub(crate) fn delete(&self, cx: &BrandedCallContext<'_>, font: Ref<FontFace>) -> WebIdlResult<bool> {
        self.flush_deferred_style_change_event(cx.vm());
        Ok(self.remove_font_face(cx.vm(), font, AllowCSSConnected::No))
    }

    fn remove_font_face(&self, vm: &Vm, font: Ref<FontFace>, allow_css_connected: AllowCSSConnected) -> bool {
        // 1. If font is CSS-connected, return false and exit this algorithm immediately.
        if allow_css_connected == AllowCSSConnected::No && font.is_css_connected() {
            return false;
        }

        // 2. Let deleted be the result of removing font from the FontFaceSet’s set entries.
        if !self.font_faces.borrow().contains(&font) {
            return false;
        }
        self.font_faces.borrow_mut(vm).retain(|entry| *entry != font);
        self.did_remove_from_set_entries(vm, font);

        // 3. If font is present in the FontFaceSet’s [[LoadedFonts]], or [[FailedFonts]] lists, remove it.
        self.loaded_fonts.borrow_mut(vm).retain(|entry| *entry != font);
        self.failed_fonts.borrow_mut(vm).retain(|entry| *entry != font);

        // 4. If font is present in the FontFaceSet’s [[LoadingFonts]] list, remove it.
        //    If font was the last item in that list (and so the list is now empty), switch the FontFaceSet to loaded.
        let was_in_loading_fonts = self.loading_fonts.borrow().contains(&font);
        self.loading_fonts.borrow_mut(vm).retain(|entry| *entry != font);
        self.did_change_loading_fonts(vm);
        if was_in_loading_fonts && self.loading_fonts.borrow().is_empty() {
            match allow_css_connected {
                AllowCSSConnected::No => self.switch_to_loaded(vm),
                // AD-HOC: The spec switches the FontFaceSet at once here too. But that can run script, and the style
                //         sheet of the font is still in the middle of its removal. So, the status changes later too.
                AllowCSSConnected::Yes => self.queue_a_task_to_switch_to_loaded(vm),
            }
        }

        true
    }

    fn did_remove_from_set_entries(&self, vm: &Vm, font: Ref<FontFace>) {
        if !font.is_hidden() {
            with_call_context(vm, self.realm, |cx| {
                self.set_entries.for_each_live(vm, |set| {
                    set.set_remove(vm, with_context_of_set(cx, set, |cx| font.wrapper(cx)));
                });
            });
        }
        font.did_leave_set(vm, self.this());
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontfaceset-clear
    pub(crate) fn clear(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        let vm = cx.vm();
        self.flush_deferred_style_change_event(vm);

        // 1. Remove all non-CSS-connected items from the FontFaceSet's set entries,
        //    its [[LoadedFonts]] list, and its [[FailedFonts]] list.
        for font_face in self
            .entries(vm)
            .values()
            .iter()
            .filter(|font_face| !font_face.is_css_connected())
        {
            self.did_remove_from_set_entries(vm, *font_face);
        }
        self.font_faces
            .borrow_mut(vm)
            .retain(|font_face| font_face.is_css_connected());
        self.loaded_fonts
            .borrow_mut(vm)
            .retain(|font_face| font_face.is_css_connected());
        self.failed_fonts
            .borrow_mut(vm)
            .retain(|font_face| font_face.is_css_connected());

        // 2. If the FontFaceSet's [[LoadingFonts]] list is non-empty, remove all items from it,
        //    then switch the FontFaceSet to loaded.
        if !self.loading_fonts.borrow().is_empty() {
            self.loading_fonts.borrow_mut(vm).clear();
            self.did_change_loading_fonts(vm);
            self.switch_to_loaded(vm);
        }
        Ok(())
    }

    // https://drafts.csswg.org/css-font-loading/#find-the-matching-font-faces
    fn find_matching_font_faces<'vm>(
        &self,
        vm: &'vm Vm,
        font: &Utf16String,
        text: &Utf16String,
    ) -> WebIdlResult<MarkedVec<'vm, Ref<FontFace>>> {
        // 1. Parse font using the CSS value syntax of the font property. If a syntax error occurs, return a syntax
        //    error.
        // If the parsed value is a CSS-wide keyword, return a syntax error.
        // NB: This case is already caught by font_family_names().

        // FIXME: Absolutize all relative lengths against the initial values of the corresponding properties. (For
        //        example, a relative font weight like bolder is evaluated against the initial value normal.)

        // FIXME: 2. If text was not explicitly provided, let it be a string containing a single space character
        //           (U+0020 SPACE).

        // 3. Let font family list be the list of font families parsed from font, and font style be the other font
        //    style attributes parsed from font.
        // NB: The generic font family keywords are skipped.
        let Some(font_family_list) = font_family_names(font) else {
            return Err(Exception::dom("SyntaxError", "Unable to parse font"));
        };

        // 5. Let matched font faces initially be an empty list.
        let matched_font_faces = MarkedVec::new(vm);

        // 6. For each family in font family list, use the font matching rules to select the font faces from available
        //    font faces that match the font style, and add them to matched font faces. The use of the unicodeRange
        //    attribute means that this may be more than just a single font face.
        // NB: The faces of injected style sheets are not available to script.
        let font_faces = MarkedVec::with_capacity(vm, self.font_faces.borrow().len());
        for font_face in self.entries(vm).values().iter() {
            if !font_face.is_hidden() {
                font_faces.push(*font_face);
            }
        }
        let font_faces = font_faces.values();
        let family_names: Vec<_> = font_faces.iter().map(|font_face| font_face.family_name()).collect();
        for font_family_name in &font_family_list {
            // FIXME: The matching below is super basic. We currently just match font family names ASCII
            //        case-insensitively.
            for (font_face, family_name) in font_faces.iter().zip(&family_names) {
                if equals_ignoring_ascii_case(family_name.as_units(), font_family_name.as_units())
                    && !matched_font_faces.values().contains(font_face)
                {
                    matched_font_faces.push(*font_face);
                }
            }
        }

        // FIXME: 7. If matched font faces is empty, set the found faces flag to false. Otherwise, set it to true.

        // 8. For each font face in matched font faces, if its defined unicode-range does not include the codepoint of
        //    at least one character in text, remove it from the list.
        let remaining_font_faces = MarkedVec::with_capacity(vm, matched_font_faces.len());
        for font_face in matched_font_faces.values().iter() {
            if font_face.unicode_ranges_include_any_of(text) {
                remaining_font_faces.push(*font_face);
            }
        }

        // 9. Return matched font faces and the found faces flag.
        Ok(remaining_font_faces)
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontfaceset-load
    pub(crate) fn load<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        font: Utf16String,
        text: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        let vm = cx.vm();
        // NB: The promise and the list of font faces are of the realm of the call, which is that of the world of the
        //     caller.
        let realm = cx.realm();

        // 1. Let font face set be the FontFaceSet object this method was called on. Let promise be a newly-created
        //    promise object.
        let promise = StoredPromise::create(vm, realm);

        // 3. Find the matching font faces from font face set using the font and text arguments passed to the function,
        //    and let font face list be the return value (ignoring the found faces flag). If a syntax error was
        //    returned, reject promise with a SyntaxError exception and terminate these steps.
        let font_face_list = match self.find_matching_font_faces(vm, &font, &text) {
            Ok(font_face_list) => font_face_list,
            Err(exception) => {
                promise.reject_with_exception(vm, exception);
                return Ok(promise.load(cx));
            }
        };

        // 4. Queue a task to run the following steps synchronously:
        // AD-HOC: Firefox and Chromium both match faces and start loading them in the current task. The web relies on
        //         this behavior, e.g. Instagram's story viewer. See the following spec issue for more details:
        //         https://github.com/w3c/csswg-drafts/issues/14804
        {
            // 1. For all of the font faces in the font face list, call their load() method.
            let wrappers = MarkedVec::with_capacity(vm, font_face_list.len());
            let promises = MarkedVec::with_capacity(vm, font_face_list.len());
            with_call_context(vm, realm, |cx| {
                for font_face in font_face_list.values().iter() {
                    wrappers.push(font_face.wrapper(cx));
                    promises.push(font_face.load_font_face(vm).raw());
                }
                let font_face_list = Array::create_from_list(vm, realm, &wrappers);

                // 2. Resolve promise with the result of waiting for all of the [[FontStatusPromise]]s of each font face in
                //    the font face list, in order.
                StoredPromise::from(get_promise_for_wait_for_all(vm, realm, &promises.values())).react(
                    vm,
                    FontFacesLoaded {
                        promise,
                        font_face_list: Value::from_object(font_face_list.upcast::<Object>()).into(),
                    },
                );
            });
        }

        // 2. Return promise. Complete the rest of these steps asynchronously.
        Ok(promise.load(cx))
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontfaceset-check
    pub(crate) fn check(
        &self,
        cx: &BrandedCallContext<'_>,
        font: Utf16String,
        text: Utf16String,
    ) -> WebIdlResult<bool> {
        // 1. Let font face set be the FontFaceSet object this method was called on.
        // 2. Find the matching font faces from font face set using the font and text arguments passed to the function,
        //    and including system fonts, and let font face list be the returned list of font faces, and found faces be
        //    the returned found faces flag. If a syntax error was returned, throw a SyntaxError exception and terminate
        //    these steps.
        let font_face_list = self.find_matching_font_faces(cx.vm(), &font, &text)?;

        // 3. If font face list is empty, or all fonts in the font face list either have a status attribute of "loaded"
        //    or are system fonts, return true. Otherwise, return false.
        // FIXME: We should check if the font face is a system font here.
        Ok(font_face_list
            .values()
            .iter()
            .all(|font_face| font_face.load_status() == FontFaceLoadStatus::Loaded))
    }

    // https://drafts.csswg.org/css-font-loading/#font-face-set-ready
    pub(crate) fn ready<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Promise<'w>> {
        // Pending style or layout changes can start a deferred font load. Flush them before returning an already
        // fulfilled promise so switching the FontFaceSet to loading can replace it with a new pending promise.
        if self.ready_promise_is_resolved.get() {
            self.update_layout(&*cx, false);
        }

        Ok(self.ready_promise().load(cx))
    }

    pub(crate) fn status(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<FontFaceSetLoadStatus> {
        Ok(self.status.get())
    }

    // https://drafts.csswg.org/css-font-loading/#fire-a-font-load-event
    fn fire_a_font_load_event(&self, vm: &Vm, name: &str, font_faces: &MarkedVec<'_, Ref<FontFace>>) {
        // To fire a font load event named e at a FontFaceSet target with optional font faces means to fire a simple
        // event named e using the FontFaceSetLoadEvent interface that also meets these conditions:
        // 1. The fontfaces attribute is initialized to the result of filtering font faces to only contain FontFace
        //    objects contained in target.
        let fontfaces = MarkedVec::with_capacity(vm, font_faces.len());
        for font_face in font_faces.values().iter() {
            if self.font_faces.borrow().contains(font_face) {
                fontfaces.push(*font_face);
            }
        }
        let event_init = EventInit::default();
        let event = FontFaceSetLoadEvent::create(vm, &Utf16String::from_utf8(name), event_init, &fontfaces);
        self.event_target.dispatch_event(event);
    }

    // https://drafts.csswg.org/css-font-loading/#ref-for-fontfaceset-pending-on-the-environment%E2%91%A1
    pub(crate) fn set_is_pending_on_the_environment(&self, vm: &Vm, is_pending_on_the_environment: bool) {
        if is_pending_on_the_environment == self.is_pending_on_the_environment.get() {
            return;
        }
        self.is_pending_on_the_environment.set(is_pending_on_the_environment);

        // Whenever a FontFaceSet goes from pending on the environment to not pending on the environment, the user agent
        // must run the following steps:
        if !is_pending_on_the_environment {
            // 1. If the FontFaceSet is stuck on the environment and its [[LoadingFonts]] list is empty, switch the
            //    FontFaceSet to loaded.
            // FIXME: We also need to mark empty FontFaceSets as loaded, so that the [[ReadyPromise]] gets resolved.
            //        Spec issue: https://github.com/w3c/csswg-drafts/issues/13538#issuecomment-3933951987
            // AD-HOC: Also switch when nothing has ever entered the LoadingFonts list: an empty set, or a set whose
            //         entries all have deferred unicode-ranges that no rendered codepoint matched. Without this the
            //         ready promise stays pending forever.
            if self.loading_fonts.borrow().is_empty() {
                self.switch_to_loaded(vm);
            }

            // 2. If the FontFaceSet is stuck on the environment, unmark it as such.
            // NB: The AD-HOC condition above covers being stuck, so nothing records it.
        }
    }

    // https://drafts.csswg.org/css-font-loading/#switch-the-fontfaceset-to-loading
    fn switch_to_loading(&self, vm: &Vm) {
        // 1. Let font face set be the given FontFaceSet.
        // 2. Set the status attribute of font face set to "loading".
        self.status.set(FontFaceSetLoadStatus::Loading);

        // 3. If font face set’s [[ReadyPromise]] slot currently holds a fulfilled promise, replace it with a fresh
        //    pending promise.
        // AD-HOC: A promise that was resolved with a set whose "then" lookup may run script is fulfilled later, so
        //         we check whether the promise was resolved instead.
        if self.ready_promise_is_resolved.replace(false) {
            self.ready_promise.set(Some(StoredPromise::create(vm, self.realm)));
        }

        // 4. Queue a task to fire a font load event named loading at font face set.
        queue_a_task(vm, TaskSource::FontLoading, self.this(), |vm, this| {
            with_temporary_execution_context_and_callbacks(this.realm, || {
                this.fire_a_font_load_event(vm, "loading", &MarkedVec::new(vm));
            });
        });
    }

    /// Called when the document may have stopped being pending, other than in a rendering update.
    pub(crate) fn did_change_environment(&self, vm: &Vm) {
        if self.is_waiting_to_switch_to_loaded() {
            self.queue_a_task_to_switch_to_loaded(vm);
        }
    }

    fn is_waiting_to_switch_to_loaded(&self) -> bool {
        !self.ready_promise_is_resolved.get() && self.loading_fonts.borrow().is_empty()
    }

    fn queue_a_task_to_switch_to_loaded(&self, vm: &Vm) {
        queue_a_task(vm, TaskSource::FontLoading, self.this(), |vm, this| {
            if this.is_waiting_to_switch_to_loaded() {
                this.switch_to_loaded(vm);
            }
        });
    }

    // https://drafts.csswg.org/css-font-loading/#switch-the-fontfaceset-to-loaded
    fn switch_to_loaded(&self, vm: &Vm) {
        // 1. Let font face set be the given FontFaceSet.
        // 2. If font face set is pending on the environment, mark it as stuck on the environment, and exit this
        //    algorithm.
        if self.is_still_pending_on_the_environment(vm) {
            return;
        }

        // NB: Pending style or layout changes can depend on a recently loaded font or start another deferred font load.
        self.update_layout(on_main_thread(vm), true);
        if !self.loading_fonts.borrow().is_empty() {
            return;
        }

        // 3. Set font face set’s status attribute to "loaded".
        let was_loading = self.status.get() == FontFaceSetLoadStatus::Loading;
        self.status.set(FontFaceSetLoadStatus::Loaded);

        self.ready_promise_is_resolved.set(true);
        // NB: Without a script running, the reactions of the promise run as soon as these steps end. A reaction can start
        //     another load, whose loading event has to come after the events of step 5.
        with_temporary_execution_context_and_callbacks(self.realm, || {
            // 4. Fulfill font face set’s [[ReadyPromise]] attribute’s value with font face set.
            self.ready_promise().resolve(vm, self.this());

            // AD-HOC: A set that never switched to loading only fulfills its ready promise. Firing loadingdone for it
            //         would report a load that never happened.
            if !was_loading {
                return;
            }

            // 5. Queue a task to perform the following steps synchronously:
            queue_a_task(vm, TaskSource::FontLoading, self.this(), |vm, this| {
                with_temporary_execution_context_and_callbacks(this.realm, || {
                    // 1. Let loaded fonts be the (possibly empty) contents of font face set’s [[LoadedFonts]] slot.
                    // 2. Let failed fonts be the (possibly empty) contents of font face set’s [[FailedFonts]] slot.
                    // 3. Reset the [[LoadedFonts]] and [[FailedFonts]] slots to empty lists.
                    let loaded_fonts = take_font_faces(vm, &this.loaded_fonts);
                    let failed_fonts = take_font_faces(vm, &this.failed_fonts);

                    // 4. Fire a font load event named loadingdone at font face set with loaded fonts.
                    this.fire_a_font_load_event(vm, "loadingdone", &loaded_fonts);

                    // 5. If font face set’s failed fonts is non-empty, fire a font load event named loadingerror at font
                    //    face set with failed fonts.
                    if !failed_fonts.is_empty() {
                        this.fire_a_font_load_event(vm, "loadingerror", &failed_fonts);
                    }
                });
            });
        });
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum AllowCSSConnected {
    No,
    Yes,
}

impl Setlike for FontFaceSet {
    fn set_entries(&self, cx: &BrandedCallContext<'_>) -> Gc<Set> {
        self.set_entries.get_or_create(cx, || {
            let set = Set::create(cx.vm(), cx.realm());
            for font_face in self.entries(cx.vm()).values().iter() {
                if !font_face.is_hidden() {
                    set.set_add(cx.vm(), font_face.wrapper(cx));
                }
            }
            set
        })
    }

    fn set_entries_size(&self) -> usize {
        self.size()
    }

    fn set_entries_contain(&self, value: Value) -> bool {
        let font_face = implementation_of::<FontFace>(value.as_object());
        !font_face.is_hidden() && self.font_faces.borrow().contains(&font_face)
    }
}

/// When the font faces of load() have loaded or failed to,
/// https://drafts.csswg.org/css-font-loading/#dom-fontfaceset-load
#[derive(Clone, Copy, Trace)]
struct FontFacesLoaded {
    promise: StoredPromise,
    font_face_list: StoredValue,
}

impl PromiseSteps for FontFacesLoaded {
    fn fulfilled<'p>(self, cx: &BrandedCallContext<'p>, _: world::Value<'p>) -> WebIdlResult<world::Value<'p>> {
        let Self {
            promise,
            font_face_list,
        } = self;
        promise.resolve(cx.vm(), font_face_list);
        Ok(world::Value::UNDEFINED)
    }

    fn rejected<'p>(self, cx: &BrandedCallContext<'p>, reason: world::Value<'p>) -> WebIdlResult<world::Value<'p>> {
        self.promise.reject(cx.vm(), reason);
        Ok(world::Value::UNDEFINED)
    }
}
