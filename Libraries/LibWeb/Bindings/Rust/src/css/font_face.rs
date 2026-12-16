/*
 * Copyright (c) 2024, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2025-2026, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! FontFace, https://drafts.csswg.org/css-font-loading/#fontface-interface

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{Gc, MarkedVec, Realm, Trace, Value, Visitor, Vm};
use libweb_rust::typed_om::{RetainedStyleValue, parse_value_for_descriptor};

use super::font_face_set::FontFaceSet;
use crate::bindings::conversions::BufferSource;
use crate::bindings::environment_settings_object::{CppEnvironmentSettingsObject, settings_object_of_realm};
use crate::bindings::interface::{
    Ref, Wrappable, allocate, cell_from_abi, cell_into_abi, with_temporary_execution_context_and_callbacks, wrap,
};
use crate::bindings::promise::{TaskSource, queue_a_global_task};
use crate::bindings::world::{self, BrandedCallContext, StoredPromise};
use crate::bindings::{Exception, WebIdlResult};

/// AtRuleID::FontFace.
const FONT_FACE_AT_RULE: u8 = 0;

/// https://drafts.csswg.org/css-font-loading/#enumdef-fontfaceloadstatus
#[derive(Clone, Copy, Eq, PartialEq)]
#[repr(u8)]
pub(crate) enum FontFaceLoadStatus {
    Unloaded = 0,
    Loading = 1,
    Loaded = 2,
    Error = 3,
}

/// https://drafts.csswg.org/css-font-loading/#dictdef-fontfacedescriptors
pub(crate) struct FontFaceDescriptors {
    pub(crate) style: Utf16String,
    pub(crate) weight: Utf16String,
    pub(crate) width: Option<Utf16String>,
    pub(crate) stretch: Utf16String,
    pub(crate) unicode_range: Utf16String,
    pub(crate) feature_settings: Utf16String,
    pub(crate) variation_settings: Utf16String,
    pub(crate) display: Utf16String,
    pub(crate) ascent_override: Utf16String,
    pub(crate) descent_override: Utf16String,
    pub(crate) line_gap_override: Utf16String,
    pub(crate) size_adjust: Utf16String,
}

/// The union (CSSOMString or BufferSource) that the constructor takes.
pub(crate) enum CSSOMStringOrBufferSource {
    CSSOMString(Utf16String),
    BufferSource(BufferSource),
}

/// The descriptors that the attributes of a FontFace reflect, in the order of font_face_attributes in CSS/FontFace.cpp.
#[derive(Clone, Copy)]
#[repr(u8)]
enum FontFaceDescriptor {
    Family = 0,
    Style = 1,
    Weight = 2,
    Stretch = 3,
    UnicodeRange = 4,
    FeatureSettings = 5,
    VariationSettings = 6,
    Display = 7,
    AscentOverride = 8,
    DescentOverride = 9,
    LineGapOverride = 10,
    SizeAdjust = 11,
}

impl FontFaceDescriptor {
    fn name(self) -> &'static str {
        match self {
            Self::Family => "font-family",
            Self::Style => "font-style",
            Self::Weight => "font-weight",
            Self::Stretch => "font-width",
            Self::UnicodeRange => "unicode-range",
            Self::FeatureSettings => "font-feature-settings",
            Self::VariationSettings => "font-variation-settings",
            Self::Display => "font-display",
            Self::AscentOverride => "ascent-override",
            Self::DescentOverride => "descent-override",
            Self::LineGapOverride => "line-gap-override",
            Self::SizeAdjust => "size-adjust",
        }
    }

    fn attribute_name(self) -> &'static str {
        match self {
            Self::Family => "family",
            Self::Style => "style",
            Self::Weight => "weight",
            Self::Stretch => "stretch",
            Self::UnicodeRange => "unicodeRange",
            Self::FeatureSettings => "featureSettings",
            Self::VariationSettings => "variationSettings",
            Self::Display => "display",
            Self::AscentOverride => "ascentOverride",
            Self::DescentOverride => "descentOverride",
            Self::LineGapOverride => "lineGapOverride",
            Self::SizeAdjust => "sizeAdjust",
        }
    }
}

unsafe extern "C" {
    fn web_css_font_face_create_state(environment: *mut c_void) -> *mut c_void;
    fn web_css_font_face_ref(state: *mut c_void);
    fn web_css_font_face_unref(state: *mut c_void);
    fn web_css_font_face_visit_edges(state: *mut c_void, visitor: *mut c_void);
    fn web_css_font_face_cssom_font_face(state: *mut c_void) -> *mut c_void;
    fn web_css_font_face_existing_cssom_font_face(state: *mut c_void) -> *mut c_void;
    fn web_css_font_face_relevant_settings_object(state: *mut c_void) -> *mut c_void;
    fn web_css_font_face_is_css_connected(state: *mut c_void) -> bool;
    fn web_css_font_face_is_from_injected_style_sheet(state: *mut c_void) -> bool;
    fn web_css_font_face_css_rule_identity(state: *mut c_void, identity: *mut u64) -> bool;
    fn web_css_font_face_status(state: *mut c_void) -> u8;
    fn web_css_font_face_set_status(state: *mut c_void, status: FontFaceLoadStatus);
    fn web_css_font_face_family_name(state: *mut c_void) -> usize;
    fn web_css_font_face_unicode_ranges_include_any_of(state: *mut c_void, text: usize) -> bool;
    fn web_css_font_face_descriptor(state: *mut c_void, descriptor: FontFaceDescriptor) -> usize;
    fn web_css_font_face_set_descriptor(state: *mut c_void, descriptor: FontFaceDescriptor, value: *const c_void);
    fn web_css_font_face_apply_descriptor(state: *mut c_void, descriptor: FontFaceDescriptor, value: *const c_void);
    fn web_css_font_face_has_urls(state: *mut c_void) -> bool;
    fn web_css_font_face_set_urls(state: *mut c_void, src: *const c_void);
    fn web_css_font_face_load_urls(state: *mut c_void);
    fn web_css_font_face_did_finish_loading_urls(state: *mut c_void);
    fn web_css_font_face_load_data(state: *mut c_void, data: ak::Span<'_, u8>);
    fn web_css_font_face_register_with_font_computer(state: *mut c_void);
    fn web_css_font_face_invalidate_font_display(state: *mut c_void);
    fn web_css_font_face_for_each_containing_set(
        state: *mut c_void,
        context: *mut c_void,
        callback: unsafe extern "C" fn(*mut c_void, *mut c_void),
    );
    fn web_css_font_face_did_join_set(state: *mut c_void, set: *mut c_void);
    fn web_css_font_face_did_leave_set(state: *mut c_void, set: *mut c_void);
}

/// The reference-counted state of a font face, which LibWeb implements in C++. The FontFace object that script sees is
/// only made from it when something asks for it.
pub(crate) struct CppFontFaceState(NonNull<c_void>);

impl Clone for CppFontFaceState {
    fn clone(&self) -> Self {
        // SAFETY: This holds a reference, so the state is live.
        unsafe { Self::from_raw(self.as_ptr()) }
    }
}

impl Drop for CppFontFaceState {
    fn drop(&mut self) {
        // SAFETY: This holds a reference.
        unsafe { web_css_font_face_unref(self.as_ptr()) };
    }
}

// SAFETY: The state visits every cell it can reach.
unsafe impl Trace for CppFontFaceState {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        let Some(raw) = visitor.as_raw() else {
            return;
        };
        // SAFETY: This holds a reference, and the visitor is live.
        unsafe { web_css_font_face_visit_edges(self.as_ptr(), raw.as_ptr().cast()) };
    }
}

impl CppFontFaceState {
    /// # Safety
    ///
    /// `font_face` must be a live FontFaceState, which this takes a reference to.
    pub(crate) unsafe fn from_raw(font_face: *mut c_void) -> Self {
        let font_face = NonNull::new(font_face).expect("C++ passes a font face");
        // SAFETY: The caller passes a live state.
        unsafe { web_css_font_face_ref(font_face.as_ptr()) };
        Self(font_face)
    }

    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    pub(crate) fn is(&self, other: &Self) -> bool {
        self.as_ptr() == other.as_ptr()
    }

    pub(crate) fn font_face(&self) -> Ref<FontFace> {
        // SAFETY: This holds a reference, and LibWeb returns a live FontFace.
        unsafe { cell_from_abi(web_css_font_face_cssom_font_face(self.as_ptr())) }
    }

    fn existing_font_face(&self) -> Option<Ref<FontFace>> {
        // SAFETY: This holds a reference.
        let font_face = unsafe { web_css_font_face_existing_cssom_font_face(self.as_ptr()) };
        // SAFETY: LibWeb returns a live FontFace, if there is one.
        (!font_face.is_null()).then(|| unsafe { cell_from_abi(font_face) })
    }

    pub(crate) fn wrapper(&self, cx: &BrandedCallContext<'_>) -> Value {
        Value::from_object(wrap(cx, self.font_face()))
    }

    fn realm(&self) -> Gc<Realm> {
        // SAFETY: This holds a reference, and LibWeb returns the live settings object of the font face.
        unsafe { CppEnvironmentSettingsObject::from_raw(web_css_font_face_relevant_settings_object(self.as_ptr())) }
            .realm()
    }

    pub(crate) fn is_css_connected(&self) -> bool {
        // SAFETY: The FontFace is live.
        unsafe { web_css_font_face_is_css_connected(self.as_ptr()) }
    }

    /// Whether the face comes from a style sheet that was injected into the document, as by a WebExtension. The set
    /// keeps it for the fonts of the document, but no script of the document sees it: it is not in the set entries
    /// that script can reach, matches nothing for load() and check(), and takes no part in the set's loading status.
    pub(crate) fn is_hidden(&self) -> bool {
        // SAFETY: The FontFace is live.
        unsafe { web_css_font_face_is_from_injected_style_sheet(self.as_ptr()) }
    }

    pub(crate) fn css_rule_identity(&self) -> Option<u64> {
        let mut identity = 0;
        // SAFETY: The FontFace is live, and the identity outlives the call.
        unsafe { web_css_font_face_css_rule_identity(self.as_ptr(), &raw mut identity) }.then_some(identity)
    }

    pub(crate) fn status(&self) -> FontFaceLoadStatus {
        // SAFETY: The FontFace is live.
        match unsafe { web_css_font_face_status(self.as_ptr()) } {
            0 => FontFaceLoadStatus::Unloaded,
            1 => FontFaceLoadStatus::Loading,
            2 => FontFaceLoadStatus::Loaded,
            _ => FontFaceLoadStatus::Error,
        }
    }

    fn set_status(&self, status: FontFaceLoadStatus) {
        // SAFETY: The FontFace is live.
        unsafe { web_css_font_face_set_status(self.as_ptr(), status) };
    }

    pub(crate) fn family_name(&self) -> Utf16String {
        // SAFETY: The FontFace is live, and LibWeb hands over the string.
        unsafe { Utf16String::from_raw_owned(web_css_font_face_family_name(self.as_ptr())) }
    }

    pub(crate) fn unicode_ranges_include_any_of(&self, text: &Utf16String) -> bool {
        // SAFETY: The FontFace is live, and this hands over a reference to the string.
        unsafe { web_css_font_face_unicode_ranges_include_any_of(self.as_ptr(), text.clone().into_raw()) }
    }

    fn descriptor(&self, descriptor: FontFaceDescriptor) -> Utf16String {
        // SAFETY: The FontFace is live, and LibWeb hands over the string.
        unsafe { Utf16String::from_raw_owned(web_css_font_face_descriptor(self.as_ptr(), descriptor)) }
    }

    fn apply_descriptor(&self, descriptor: FontFaceDescriptor, value: RetainedStyleValue) {
        // SAFETY: The FontFace is live, and this hands over the value.
        unsafe { web_css_font_face_apply_descriptor(self.as_ptr(), descriptor, value.into_raw()) };
    }

    fn has_urls(&self) -> bool {
        // SAFETY: The FontFace is live.
        unsafe { web_css_font_face_has_urls(self.as_ptr()) }
    }

    fn containing_sets<'vm>(&self, vm: &'vm Vm) -> MarkedVec<'vm, Ref<FontFaceSet>> {
        unsafe extern "C" fn append_set(context: *mut c_void, set: *mut c_void) {
            // SAFETY: The context is the list below, which outlives the call, and LibWeb passes a live FontFaceSet.
            unsafe { (*context.cast::<MarkedVec<'_, Ref<FontFaceSet>>>()).push(cell_from_abi(set)) };
        }

        let mut sets = MarkedVec::new(vm);
        // SAFETY: The FontFace is live, and the list outlives the call.
        unsafe { web_css_font_face_for_each_containing_set(self.as_ptr(), (&raw mut sets).cast(), append_set) };
        sets
    }

    pub(crate) fn did_join_set(&self, set: Ref<FontFaceSet>) {
        // SAFETY: The FontFace and the set are live.
        unsafe { web_css_font_face_did_join_set(self.as_ptr(), cell_into_abi(set)) };
    }

    pub(crate) fn did_leave_set(&self, set: Ref<FontFaceSet>) {
        // SAFETY: The FontFace and the set are live.
        unsafe { web_css_font_face_did_leave_set(self.as_ptr(), cell_into_abi(set)) };
    }

    fn register_with_font_computer(&self) {
        // SAFETY: The FontFace is live.
        unsafe { web_css_font_face_register_with_font_computer(self.as_ptr()) };
    }

    fn fulfill_status_promise(&self, vm: &Vm) {
        // NB: A FontFace that script has not asked for its promise creates it already settled.
        if let Some(font_face) = self.existing_font_face()
            && let Some(promise) = font_face.font_status_promise.get()
        {
            promise.resolve(vm, font_face);
        }
    }

    fn reject_status_promise(&self, vm: &Vm, reason: Exception) {
        if self.status() == FontFaceLoadStatus::Error {
            return;
        }
        if let Some(font_face) = self.existing_font_face()
            && let Some(promise) = font_face.font_status_promise.get()
        {
            promise.reject_with_exception(vm, reason);
            promise.mark_as_handled(vm);
        }
        self.set_status(FontFaceLoadStatus::Error);
    }

    fn did_finish_loading_in_containing_sets(&self, vm: &Vm, succeeded: bool) {
        // For each FontFaceSet font face is in:
        for set in self.containing_sets(vm).values().iter() {
            // NB: Switching a FontFaceSet to loaded can run script that deletes the font face from sets.
            if !self.containing_sets(vm).values().contains(set) {
                continue;
            }

            // 1. Add font face to the FontFaceSet’s [[LoadedFonts]] list, or to its [[FailedFonts]] list.
            // 2. Remove font face from the FontFaceSet’s [[LoadingFonts]] list. If font was the last item in that list
            //    (and so the list is now empty), switch the FontFaceSet to loaded.
            set.font_finished_loading(vm, self.clone(), succeeded);
        }
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-load
    pub(crate) fn load(&self, vm: &Vm) {
        // OPTIMIZATION: Styling can initiate the load without exposing a FontFace or its promise.
        // 1. Let font face be the FontFace object on which this method was called.

        // 2. If font face’s [[Urls]] slot is null, or its status attribute is anything other than "unloaded",
        //    return font face’s [[FontStatusPromise]] and abort these steps.
        if !self.has_urls() || self.status() != FontFaceLoadStatus::Unloaded {
            return;
        }

        // 3. Otherwise, set font face’s status attribute to "loading", return font face’s [[FontStatusPromise]],
        //    and continue executing the rest of this algorithm asynchronously.
        self.set_status(FontFaceLoadStatus::Loading);

        // AD-HOC: Switch the containing FontFaceSets to "loading" for URL-backed fonts too, mirroring the step the
        //         constructor performs for BufferSource-backed fonts.
        // Spec issue: https://github.com/w3c/csswg-drafts/issues/13235
        with_temporary_execution_context_and_callbacks(self.realm(), || {
            for set in self.containing_sets(vm).values().iter() {
                set.font_started_loading(vm, self.clone());
            }
        });

        // AD-HOC: The remaining steps run on the current task rather than truly async. So the fetch is observably in
        //         flight by the time load() returns. Style computation depends on that: When computing a style wants a
        //         font loaded, the in-flight fetch must engage the document-load-event delayer within the same task.
        //         Only the fetch kickoff happens sync; the load operation itself, and the completion steps below,
        //         remain async.
        // 4. Using the value of font face’s [[Urls]] slot, attempt to load a font as defined in [CSS-FONTS-3],
        //    as if it was the value of a @font-face rule’s src descriptor.
        // NB: did_load_urls() implements step 5.
        // SAFETY: The FontFace is live.
        unsafe { web_css_font_face_load_urls(self.as_ptr()) };
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-load
    pub(crate) fn did_load_urls(&self, vm: &Vm, succeeded: bool) {
        // 5. When the load operation completes, successfully or not, queue a task to run the following steps
        //    synchronously:
        queue_a_global_task(
            vm,
            self.realm().global_object(),
            TaskSource::FontLoading,
            (self.clone(), succeeded),
            |vm, (font_face, succeeded)| {
                with_temporary_execution_context_and_callbacks(font_face.realm(), || {
                    // 1. If the attempt to load fails, reject font face’s [[FontStatusPromise]] with a DOMException
                    //    whose name is "NetworkError" and set font face’s status attribute to "error".
                    if !succeeded {
                        // NB: reject_status_promise() also marks the promise as handled: A font that fails to load must
                        //     not surface an unhandled rejection on a page that never looks at the FontFace API.
                        font_face.reject_status_promise(vm, failed_to_load_font());
                        // SAFETY: The FontFace is live.
                        unsafe { web_css_font_face_invalidate_font_display(font_face.as_ptr()) };

                        font_face.did_finish_loading_in_containing_sets(vm, false);
                    }
                    // 2. Otherwise, font face now represents the loaded font; fulfill font face’s [[FontStatusPromise]]
                    //    with font face and set font face’s status attribute to "loaded".
                    else {
                        font_face.set_status(FontFaceLoadStatus::Loaded);
                        font_face.fulfill_status_promise(vm);
                        font_face.register_with_font_computer();

                        font_face.did_finish_loading_in_containing_sets(vm, true);
                    }

                    // SAFETY: The FontFace is live.
                    unsafe { web_css_font_face_did_finish_loading_urls(font_face.as_ptr()) };
                });
            },
        );
    }

    // https://drafts.csswg.org/css-font-loading/#font-face-constructor
    pub(crate) fn did_load_data(&self, vm: &Vm, error_message: Option<Utf16String>) {
        // 3. When this is completed, successfully or not, queue a task to run the following steps synchronously:
        queue_a_global_task(
            vm,
            self.realm().global_object(),
            TaskSource::FontLoading,
            (self.clone(), error_message),
            |vm, (font_face, error_message)| {
                with_temporary_execution_context_and_callbacks(font_face.realm(), || {
                    // 1. If the load was successful, font face now represents the parsed font;
                    //    fulfill font face’s [[FontStatusPromise]] with font face, and set its status attribute to
                    //    "loaded".
                    // FIXME: Are we supposed to set the properties of the FontFace based on the loaded vector font?
                    let Some(error_message) = error_message else {
                        font_face.set_status(FontFaceLoadStatus::Loaded);
                        font_face.fulfill_status_promise(vm);
                        font_face.register_with_font_computer();

                        font_face.did_finish_loading_in_containing_sets(vm, true);
                        return;
                    };

                    // 2. Otherwise, reject font face’s [[FontStatusPromise]] with a DOMException named "SyntaxError"
                    //    and set font face’s status attribute to "error".
                    font_face.reject_status_promise(vm, Exception::syntax_error(error_message));

                    font_face.did_finish_loading_in_containing_sets(vm, false);
                });
            },
        );
    }
}

fn failed_to_load_font() -> Exception {
    Exception::Dom("NetworkError", Utf16String::from_ascii(b"Failed to load font"))
}

// https://drafts.csswg.org/css-font-loading/#fontface
#[derive(Trace)]
pub(crate) struct FontFace {
    state: CppFontFaceState,
    font_status_promise: Cell<Option<StoredPromise>>, // [[FontStatusPromise]]
    #[gc(untraced)]
    data: RefCell<Vec<u8>>,        // [[Data]]
}

impl Wrappable for FontFace {
    const TRACED_ON_OWNER_THREAD_ONLY: bool = true;
}

impl FontFace {
    pub(crate) fn create(vm: &Vm, state: CppFontFaceState) -> Ref<Self> {
        allocate(vm, |_| Self {
            state,
            font_status_promise: Cell::new(None),
            data: RefCell::new(Vec::new()),
        })
    }

    // https://drafts.csswg.org/css-font-loading/#font-face-constructor
    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        family: Utf16String,
        source: CSSOMStringOrBufferSource,
        descriptors: FontFaceDescriptors,
    ) -> WebIdlResult<Ref<Self>> {
        let vm = cx.vm();

        // 1. Let font face be a fresh FontFace object. Set font face’s status attribute to "unloaded",
        //    Set its internal [[FontStatusPromise]] slot to a fresh pending Promise object.
        // NB: The promise is of the principal realm, as script of every world shares the font face.
        let environment = settings_object_of_realm(vm, cx.realm());
        let realm = environment.realm();
        // SAFETY: The settings object is live, and LibWeb hands over a reference to the state.
        let state = CppFontFaceState(
            NonNull::new(unsafe { web_css_font_face_create_state(environment.as_ptr()) })
                .expect("LibWeb returns a state"),
        );
        let font_face = state.font_face();
        font_face
            .font_status_promise
            .set(Some(StoredPromise::create(vm, realm)));

        //    Parse the family argument, and the members of the descriptors argument,
        //    according to the grammars of the corresponding descriptors of the CSS @font-face rule.
        //    If the source argument is a CSSOMString, parse it according to the grammar of the CSS src descriptor of the @font-face rule.
        //    If any of them fail to parse correctly, reject font face’s [[FontStatusPromise]] with a DOMException named "SyntaxError",
        //    set font face’s corresponding attributes to the empty string, and set font face’s status attribute to "error".
        //    Otherwise, set font face’s corresponding attributes to the serialization of the parsed values.
        let invalid = |name: &str| {
            Exception::syntax_error(Utf16String::from_utf8(&format!("FontFace constructor: Invalid {name}")))
        };
        let try_set_descriptor = |descriptor: FontFaceDescriptor, string: &Utf16String| match parse_value_for_descriptor(
            FONT_FACE_AT_RULE,
            descriptor.name(),
            string,
        ) {
            Some(value) => state.apply_descriptor(descriptor, value),
            None => state.reject_status_promise(vm, invalid(descriptor.name())),
        };
        try_set_descriptor(FontFaceDescriptor::Family, &family);
        try_set_descriptor(FontFaceDescriptor::Style, &descriptors.style);
        try_set_descriptor(FontFaceDescriptor::Weight, &descriptors.weight);
        try_set_descriptor(
            FontFaceDescriptor::Stretch,
            descriptors.width.as_ref().unwrap_or(&descriptors.stretch),
        );
        try_set_descriptor(FontFaceDescriptor::UnicodeRange, &descriptors.unicode_range);
        try_set_descriptor(FontFaceDescriptor::FeatureSettings, &descriptors.feature_settings);
        try_set_descriptor(FontFaceDescriptor::VariationSettings, &descriptors.variation_settings);
        try_set_descriptor(FontFaceDescriptor::Display, &descriptors.display);
        try_set_descriptor(FontFaceDescriptor::AscentOverride, &descriptors.ascent_override);
        try_set_descriptor(FontFaceDescriptor::DescentOverride, &descriptors.descent_override);
        try_set_descriptor(FontFaceDescriptor::LineGapOverride, &descriptors.line_gap_override);
        try_set_descriptor(FontFaceDescriptor::SizeAdjust, &descriptors.size_adjust);
        let mut parsed_source = None;
        if let CSSOMStringOrBufferSource::CSSOMString(source) = &source {
            parsed_source = parse_value_for_descriptor(FONT_FACE_AT_RULE, "src", source);
            if parsed_source.is_none() {
                state.reject_status_promise(vm, invalid("src"));
            }
        }

        //    Return font face. If font face’s status is "error", terminate this algorithm;
        //    otherwise, complete the rest of these steps asynchronously.
        // FIXME: Do the rest of this asynchronously.
        if state.status() == FontFaceLoadStatus::Error {
            return Ok(font_face);
        }

        // 2. If the source argument was a CSSOMString, set font face’s internal [[Urls]] slot to the string.
        //    If the source argument was a BinaryData, set font face’s internal [[Data]] slot to the passed argument.
        match source {
            CSSOMStringOrBufferSource::CSSOMString(_) => {
                let parsed_source = parsed_source.expect("a source that does not parse is an error");
                // SAFETY: The FontFace is live, and this hands over the value.
                unsafe { web_css_font_face_set_urls(state.as_ptr(), parsed_source.into_raw()) };
            }
            CSSOMStringOrBufferSource::BufferSource(source) => {
                // SAFETY: Copying the bytes neither runs script nor allocates a cell.
                *font_face.data.borrow_mut() = unsafe { source.with_bytes(<[u8]>::to_vec) };
            }
        }

        if font_face.data.borrow().is_empty() && !state.has_urls() {
            state.reject_status_promise(
                vm,
                Exception::syntax_error(Utf16String::from_ascii(b"FontFace constructor: Invalid font source")),
            );
        }

        // 3. If font face’s [[Data]] slot is not null, queue a task to run the following steps synchronously:
        if font_face.data.borrow().is_empty() {
            return Ok(font_face);
        }
        queue_a_global_task(
            vm,
            realm.global_object(),
            TaskSource::FontLoading,
            font_face,
            |vm, font_face| {
                let state = &font_face.state;
                with_temporary_execution_context_and_callbacks(state.realm(), || {
                    // 1. Set font face’s status attribute to "loading".
                    state.set_status(FontFaceLoadStatus::Loading);

                    // 2. For each FontFaceSet font face is in:
                    for set in state.containing_sets(vm).values().iter() {
                        // 1. If the FontFaceSet’s [[LoadingFonts]] list is empty, switch the FontFaceSet to loading.
                        // 2. Append font face to the FontFaceSet’s [[LoadingFonts]] list.
                        set.font_started_loading(vm, state.clone());
                    }

                    // 3. Asynchronously, attempt to parse the data in it as a font.
                    //    When this is completed, successfully or not, queue a task to run the following steps synchronously:
                    // NB: did_load_data() implements the steps of that task.
                    let data = font_face.data.take();
                    // SAFETY: The FontFace is live, and LibWeb copies the bytes.
                    unsafe { web_css_font_face_load_data(state.as_ptr(), ak::Span::new(&data)) };
                });
            },
        );

        Ok(font_face)
    }

    pub(crate) fn state(&self) -> &CppFontFaceState {
        &self.state
    }

    // https://drafts.csswg.org/css-font-loading/#fontface-interface
    fn set_descriptor(&self, descriptor: FontFaceDescriptor, string: &Utf16String) -> WebIdlResult<()> {
        // On setting, parse the string according to the grammar for the corresponding @font-face descriptor.
        // If it does not match the grammar, throw a SyntaxError; otherwise, set the attribute to the serialization of
        // the parsed value.
        let Some(value) = parse_value_for_descriptor(FONT_FACE_AT_RULE, descriptor.name(), string) else {
            return Err(Exception::syntax_error(Utf16String::from_utf8(&format!(
                "FontFace.{} setter: Invalid descriptor value",
                descriptor.attribute_name()
            ))));
        };
        // SAFETY: The FontFace is live, and this hands over the value.
        unsafe { web_css_font_face_set_descriptor(self.state.as_ptr(), descriptor, value.into_raw()) };
        Ok(())
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-family
    pub(crate) fn family(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.state.descriptor(FontFaceDescriptor::Family))
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-family
    pub(crate) fn set_family(&self, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
        self.set_descriptor(FontFaceDescriptor::Family, &value)
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-style
    pub(crate) fn style(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.state.descriptor(FontFaceDescriptor::Style))
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-style
    pub(crate) fn set_style(&self, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
        self.set_descriptor(FontFaceDescriptor::Style, &value)
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-weight
    pub(crate) fn weight(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.state.descriptor(FontFaceDescriptor::Weight))
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-weight
    pub(crate) fn set_weight(&self, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
        self.set_descriptor(FontFaceDescriptor::Weight, &value)
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-stretch
    pub(crate) fn stretch(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.state.descriptor(FontFaceDescriptor::Stretch))
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-stretch
    pub(crate) fn set_stretch(&self, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
        self.set_descriptor(FontFaceDescriptor::Stretch, &value)
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-unicoderange
    pub(crate) fn unicode_range(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.state.descriptor(FontFaceDescriptor::UnicodeRange))
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-unicoderange
    pub(crate) fn set_unicode_range(&self, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
        self.set_descriptor(FontFaceDescriptor::UnicodeRange, &value)
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-featuresettings
    pub(crate) fn feature_settings(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.state.descriptor(FontFaceDescriptor::FeatureSettings))
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-featuresettings
    pub(crate) fn set_feature_settings(&self, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
        self.set_descriptor(FontFaceDescriptor::FeatureSettings, &value)
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-variationsettings
    pub(crate) fn variation_settings(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.state.descriptor(FontFaceDescriptor::VariationSettings))
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-variationsettings
    pub(crate) fn set_variation_settings(&self, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
        self.set_descriptor(FontFaceDescriptor::VariationSettings, &value)
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-display
    pub(crate) fn display(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.state.descriptor(FontFaceDescriptor::Display))
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-display
    pub(crate) fn set_display(&self, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
        self.set_descriptor(FontFaceDescriptor::Display, &value)
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-ascentoverride
    pub(crate) fn ascent_override(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.state.descriptor(FontFaceDescriptor::AscentOverride))
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-ascentoverride
    pub(crate) fn set_ascent_override(&self, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
        self.set_descriptor(FontFaceDescriptor::AscentOverride, &value)
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-descentoverride
    pub(crate) fn descent_override(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.state.descriptor(FontFaceDescriptor::DescentOverride))
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-descentoverride
    pub(crate) fn set_descent_override(&self, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
        self.set_descriptor(FontFaceDescriptor::DescentOverride, &value)
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-linegapoverride
    pub(crate) fn line_gap_override(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.state.descriptor(FontFaceDescriptor::LineGapOverride))
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-linegapoverride
    pub(crate) fn set_line_gap_override(&self, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
        self.set_descriptor(FontFaceDescriptor::LineGapOverride, &value)
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-sizeadjust
    pub(crate) fn size_adjust(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.state.descriptor(FontFaceDescriptor::SizeAdjust))
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-sizeadjust
    pub(crate) fn set_size_adjust(&self, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
        self.set_descriptor(FontFaceDescriptor::SizeAdjust, &value)
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-status
    pub(crate) fn status(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<FontFaceLoadStatus> {
        Ok(self.state.status())
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-load
    pub(crate) fn load<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Promise<'w>> {
        Ok(self.load_font_face(cx.vm()).load(cx))
    }

    pub(crate) fn load_font_face(&self, vm: &Vm) -> StoredPromise {
        self.state.load(vm);
        self.font_status_promise(vm)
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-loaded
    pub(crate) fn loaded<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Promise<'w>> {
        Ok(self.font_status_promise(cx.vm()).load(cx))
    }

    fn font_status_promise(&self, vm: &Vm) -> StoredPromise {
        if let Some(promise) = self.font_status_promise.get() {
            return promise;
        }

        // NB: A CSS-connected font face can have been loaded before script asked for its promise.
        let realm = self.state.realm();
        with_temporary_execution_context_and_callbacks(realm, || {
            let promise = StoredPromise::create(vm, realm);
            self.font_status_promise.set(Some(promise));
            match self.state.status() {
                FontFaceLoadStatus::Unloaded | FontFaceLoadStatus::Loading => {}
                FontFaceLoadStatus::Loaded => promise.resolve(vm, self.state.font_face()),
                FontFaceLoadStatus::Error => {
                    promise.reject_with_exception(vm, failed_to_load_font());
                    promise.mark_as_handled(vm);
                }
            }
            promise
        })
    }
}
