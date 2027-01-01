/*
 * Copyright (c) 2024, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2025-2026, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! FontFace, https://drafts.csswg.org/css-font-loading/#fontface-interface

use core::cell::{Cell, RefCell};
use core::sync::atomic::{AtomicU64, Ordering};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use ak::time::Duration;
use ak::{Utf16FlyString, Utf16String};
use libgfx_rust::face_font::RenderingTypeface;
use libgfx_rust::font::PendingFontState;
use libgfx_rust::typeface::Typeface;
use libjs_rust::api::{
    EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, GcWeak, MarkedVec, Realm, RecordedCell, Trace, Value, Vm,
};
use libweb_rust::fonts::{
    FfiLengthResolutionContext, FfiViewportSize, FontDisplay, FontFaceDescriptor, FontFaceGroup, FontFaceKey,
    FontFaceRuleDescriptors, FontFaceRuleId, FontFaceValues, LoadableFontSource, PublishedFontFace, ScopeSheet,
    length_resolution_context_of_document, loadable_font_sources, set_font_face_rule_descriptor,
};
use libweb_rust::typed_om::parse_value_for_descriptor;
use libweb_rust::{NativeStyleSheet, at_rule_id};

use super::css_font_face_rule::handle_descriptor_change;
use super::font_computer::{
    FontComputer, FontComputerRef, font_computer_for_font_source, font_computer_of_sheet, owning_document_of_sheet,
};
use super::font_face_set::FontFaceSet;
use super::font_loader::{FontLoader, FontLoaderRef, WaitsForFont, load_font};
use crate::bindings::conversions::BufferSource;
use crate::bindings::environment_settings_object::{CppEnvironmentSettingsObject, settings_object_of_realm};
use crate::bindings::global_object::window_from_global_object;
use crate::bindings::interface::{
    Ref, Wrappable, Wrapped, allocate, with_temporary_execution_context_and_callbacks, wrap,
};
use crate::bindings::promise::{TaskSource, WaitingSteps, queue_a_global_task};
use crate::bindings::world::{self, BrandedCallContext, StoredPromise, on_main_thread};
use crate::bindings::{Exception, WebIdlResult};
use crate::platform::timer::CppTimer;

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
pub(crate) enum DOMStringOrBufferSource {
    DOMString(Utf16String),
    BufferSource(BufferSource),
}

/// The number a cascade names a face by, which no other face of the process has.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct FontFaceId(u64);

impl FontFaceId {
    fn next() -> Self {
        static NEXT_FONT_FACE_ID: AtomicU64 = AtomicU64::new(1);
        Self(NEXT_FONT_FACE_ID.fetch_add(1, Ordering::Relaxed))
    }
}

type WeakFontFace = GcWeak<EmbedderCell<Wrapped<FontFace>>>;

thread_local! {
    /// The font faces of this thread. A face belongs to the agent that made it, so an agent only finds its own.
    static FONT_FACES_BY_ID: RefCell<HashMap<FontFaceId, WeakFontFace>> = RefCell::default();
}

/// Asks for the load of the pending face that a cascade names by this number, and gives its period, or None for a face
/// that is gone.
pub(crate) fn resolve_pending_face(id: u64) -> Option<PendingFontState> {
    let font_face = FONT_FACES_BY_ID.with_borrow(|font_faces| font_faces.get(&FontFaceId(id)).and_then(GcWeak::get));
    // NB: A layout can want a face that left its last font source before the layout was taken in. The face stays around
    //     until the next collection, but nothing renders with it anymore, so it must not start loading.
    match font_face {
        Some(font_face) if !font_face.containing_sets.borrow().is_empty() => {
            Some(font_face.resolve_for_rendering(Vm::of_this_thread()))
        }
        _ => None,
    }
}

/// The @font-face rule that a face is connected to.
#[derive(Trace)]
pub(crate) struct CssConnection {
    #[gc(untraced)]
    rule: FontFaceRuleId,
    sheet: ScopeSheet,
}

// NB: Style sheets share state with the whole document's style without synchronization.
static CSS_CONNECTION_CLASS: EmbedderClass<CssConnection> =
    EmbedderClass::new("CssConnection").traced_on_owner_thread_only();

impl EmbedderValue for CssConnection {
    const CLASS: &'static EmbedderClass<Self> = &CSS_CONNECTION_CLASS;
}

pub(crate) type CssConnectionRef = Gc<EmbedderCell<CssConnection>>;

impl CssConnection {
    pub(crate) fn sheet(&self) -> &ScopeSheet {
        &self.sheet
    }
}

/// https://drafts.csswg.org/css-fonts-4/#font-display-timeline
#[derive(Clone, Copy, PartialEq, Eq)]
enum FontDisplayPeriod {
    Block,
    Swap,
    Failure,
}

// https://drafts.csswg.org/css-font-loading/#fontface
#[derive(Trace)]
pub(crate) struct FontFace {
    this: RecordedCell<Option<Ref<FontFace>>>,
    environment: CppEnvironmentSettingsObject,
    #[gc(untraced)]
    id: FontFaceId,

    font_status_promise: RecordedCell<Option<StoredPromise>>, // [[FontStatusPromise]]
    #[gc(untraced)]
    data: RefCell<Box<[u8]>>,              // [[Data]]
    #[gc(untraced)]
    urls: RefCell<Rc<[LoadableFontSource]>>, // [[Urls]]
    #[gc(untraced)]
    status: Cell<FontFaceLoadStatus>,

    #[gc(untraced)]
    values: RefCell<FontFaceValues>,
    #[gc(untraced)]
    parsed_font: RefCell<Option<Arc<Typeface>>>,
    /// What the face renders with right now, published for a cascade on any thread: its typeface while its font-display
    /// period has not failed.
    #[gc(untraced)]
    rendering_typeface: RenderingTypeface,
    font_loader: RecordedCell<Option<FontLoaderRef>>,

    // https://drafts.csswg.org/css-fonts-4/#font-display-timeline
    #[gc(untraced)]
    font_download_timer_start: Cell<Option<Instant>>,
    font_download_timer: GcRefCell<Option<CppTimer>>,
    #[gc(untraced)]
    font_display_time_for_testing: Cell<Option<u32>>,
    #[gc(untraced)]
    font_display_period: Cell<FontDisplayPeriod>,
    font_display_failed: Cell<bool>,
    font_download_completed: Cell<bool>,

    is_from_injected_style_sheet: bool,
    css_connection: RecordedCell<Option<CssConnectionRef>>,
    containing_sets: GcRefCell<Vec<Ref<FontFaceSet>>>,
}

impl Wrappable for FontFace {
    const TRACED_ON_OWNER_THREAD_ONLY: bool = true;
}

impl Drop for FontFace {
    fn drop(&mut self) {
        // NB: The faces of a thread that exits can go after its map.
        let _ = FONT_FACES_BY_ID.try_with(|font_faces| font_faces.borrow_mut().remove(&self.id));
    }
}

impl WaitsForFont for Wrapped<FontFace> {
    fn did_load_font(font_face: Ref<FontFace>, vm: &Vm, typeface: Result<Arc<Typeface>, &str>) {
        let error_message = match typeface {
            Ok(typeface) => {
                font_face.set_parsed_font(Some(typeface));
                None
            }
            Err(error) => Some(Utf16String::from_utf8(&format!("Failed to load font: {error}"))),
        };
        font_face.did_load_data(vm, error_message);
    }
}

impl FontFace {
    fn create(vm: &Vm, environment: CppEnvironmentSettingsObject, is_from_injected_style_sheet: bool) -> Ref<Self> {
        let id = FontFaceId::next();
        let font_face = allocate(vm, |_| Self {
            this: RecordedCell::new(None),
            environment,
            id,
            font_status_promise: RecordedCell::new(None),
            data: RefCell::default(),
            urls: RefCell::new(Rc::new([])),
            status: Cell::new(FontFaceLoadStatus::Unloaded),
            values: RefCell::default(),
            parsed_font: RefCell::new(None),
            rendering_typeface: RenderingTypeface::default(),
            font_loader: RecordedCell::new(None),
            font_download_timer_start: Cell::new(None),
            font_download_timer: GcRefCell::new(None),
            font_display_time_for_testing: Cell::new(None),
            font_display_period: Cell::new(FontDisplayPeriod::Block),
            font_display_failed: Cell::new(false),
            font_download_completed: Cell::new(false),
            is_from_injected_style_sheet,
            css_connection: RecordedCell::new(None),
            containing_sets: GcRefCell::new(Vec::new()),
        });
        font_face.this.set(Some(font_face));
        let weak_font_face = GcWeak::new(vm.heap(), font_face);
        FONT_FACES_BY_ID.with_borrow_mut(|font_faces| font_faces.insert(id, weak_font_face));
        font_face
    }

    // https://drafts.csswg.org/css-font-loading/#font-face-css-connection
    pub(crate) fn create_css_connected(
        vm: &Vm,
        environment: CppEnvironmentSettingsObject,
        sheet: &NativeStyleSheet,
        rule: FontFaceRuleId,
        descriptors: &FontFaceRuleDescriptors,
    ) -> Ref<Self> {
        let font_face = Self::create(vm, environment, sheet.is_from_injected_sheet());
        let connection = CSS_CONNECTION_CLASS.allocate(vm, |_| CssConnection {
            rule,
            sheet: ScopeSheet::new(sheet),
        });
        font_face.css_connection.set(Some(connection));
        font_face.reparse_connected_css_font_face_rule_descriptors(vm, descriptors);

        // NB: A change to the rule's src connects a new FontFace, so the sources stay the rule's for this one's lifetime.
        *font_face.urls.borrow_mut() = descriptors.sources();
        font_face
    }

    pub(crate) fn reparse_connected_css_font_face_rule_descriptors(
        &self,
        vm: &Vm,
        descriptors: &FontFaceRuleDescriptors,
    ) {
        // NB: Finding what lengths resolve against can publish the faces, which reads the values.
        let length = self.length_resolution_context(vm);
        descriptors.apply_to(&mut self.values.borrow_mut(), &length);
        self.update_font_display_period(vm);
    }

    fn this(&self) -> Ref<Self> {
        self.this.get().expect("a FontFace knows itself once it is created")
    }

    pub(crate) fn wrapper(&self, cx: &BrandedCallContext<'_>) -> Value {
        Value::from_object(wrap(cx, self.this()))
    }

    fn realm(&self) -> Gc<Realm> {
        self.environment.realm()
    }

    pub(crate) fn is_css_connected(&self) -> bool {
        self.css_connection.get().is_some()
    }

    /// Whether the face comes from a style sheet that was injected into the document, as by a WebExtension. The set
    /// keeps it for the fonts of the document, but no script of the document sees it: it is not in the set entries
    /// that script can reach, matches nothing for load() and check(), and takes no part in the set's loading status.
    pub(crate) fn is_hidden(&self) -> bool {
        self.is_from_injected_style_sheet
    }

    pub(crate) fn css_rule_identity(&self) -> Option<u64> {
        self.css_connection.get().map(|connection| connection.rule.rule)
    }

    pub(crate) fn id(&self) -> FontFaceId {
        self.id
    }

    pub(crate) fn load_status(&self) -> FontFaceLoadStatus {
        self.status.get()
    }

    pub(crate) fn family_name(&self) -> Utf16FlyString {
        self.values.borrow().family().clone()
    }

    pub(crate) fn unicode_ranges_include_any_of(&self, text: &Utf16String) -> bool {
        self.values.borrow().unicode_ranges_include_any_of(text)
    }

    fn descriptor(&self, descriptor: FontFaceDescriptor) -> Utf16String {
        self.values.borrow().text(descriptor).clone()
    }

    fn has_urls(&self) -> bool {
        !self.urls.borrow().is_empty()
    }

    /// The key the font computer files this face under, and matching selects it by.
    pub(crate) fn matching_key(&self) -> FontFaceKey {
        self.values.borrow().matching_key()
    }

    /// Adds what font resolution reads of the face to the group of its key.
    pub(crate) fn add_to_group(&self, group: &mut FontFaceGroup) {
        group.add(&PublishedFontFace {
            id: self.id.0,
            values: &self.values.borrow(),
            typeface: self.parsed_font.borrow().clone(),
            rendering_typeface: &self.rendering_typeface,
            rendering_state: self.rendering_state_without_requesting(),
            has_urls: self.has_urls(),
            is_unusable: self.font_display_failed.get() || self.status.get() == FontFaceLoadStatus::Error,
        });
    }

    pub(crate) fn should_be_registered_with_font_computer(&self) -> bool {
        self.is_css_connected() || self.has_urls() || self.status.get() == FontFaceLoadStatus::Loaded
    }

    fn containing_sets<'vm>(&self, vm: &'vm Vm) -> MarkedVec<'vm, Ref<FontFaceSet>> {
        let sets = MarkedVec::new(vm);
        sets.extend_from_slice(&self.containing_sets.borrow());
        sets
    }

    pub(crate) fn did_join_set(&self, vm: &Vm, set: Ref<FontFaceSet>) {
        self.containing_sets.borrow_mut(vm).push(set);
        if self.should_be_registered_with_font_computer()
            && let Some(font_computer) = font_computer_for_font_source(vm, set.relevant_settings_object())
        {
            font_computer.register_font_face(vm, self.this());
        }
    }

    pub(crate) fn did_leave_set(&self, vm: &Vm, set: Ref<FontFaceSet>) {
        if self.should_be_registered_with_font_computer()
            && let Some(font_computer) = font_computer_for_font_source(vm, set.relevant_settings_object())
        {
            font_computer.unregister_font_face(vm, self.this());
        }
        self.containing_sets.borrow_mut(vm).retain(|entry| *entry != set);
    }

    fn font_computer(&self, vm: &Vm) -> Option<FontComputerRef> {
        self.containing_sets(vm)
            .values()
            .iter()
            .find_map(|set| font_computer_for_font_source(vm, set.relevant_settings_object()))
    }

    fn register_with_font_computer(&self, vm: &Vm) {
        if let Some(font_computer) = self.font_computer(vm) {
            font_computer.register_font_face(vm, self.this());
        }
    }

    /// What the lengths of the descriptors resolve against.
    fn length_resolution_context(&self, vm: &Vm) -> FfiLengthResolutionContext {
        let document = self
            .css_connection
            .get()
            .and_then(|connection| owning_document_of_sheet(vm, &connection.sheet))
            .or_else(|| {
                window_from_global_object(self.environment.global_object()).map(|window| window.associated_document())
            });
        match document {
            Some(document) => length_resolution_context_of_document(on_main_thread(vm), document.cell()),
            None => FfiLengthResolutionContext::outside_an_element(FfiViewportSize::default()),
        }
    }

    pub(crate) fn disconnect_from_css_rule(&self, vm: &Vm) {
        let Some(connection) = self.css_connection.get() else {
            return;
        };
        if let Some(font_computer) = font_computer_of_sheet(vm, &connection.sheet) {
            font_computer.fonts().remove_css_connected_font(vm, self.this());
            font_computer.remove_connected_font_face(vm, connection.rule);
        }
        self.css_connection.set(None);
    }

    // https://drafts.csswg.org/css-fonts-4/#font-display-timeline
    fn resolve_for_rendering(&self, vm: &Vm) -> PendingFontState {
        if self.font_display_failed.get() || self.status.get() == FontFaceLoadStatus::Error {
            return PendingFontState::Failed;
        }
        if self.status.get() == FontFaceLoadStatus::Loaded {
            return PendingFontState::Visible;
        }

        // https://drafts.csswg.org/css-font-loading/#font-face-load
        // When this happens, they must act as if they had called the corresponding FontFace’s load() method described here.
        self.load_without_promise(vm);

        // At the moment the user agent first attempts to use a given downloaded font face on a page,
        // the font face's font download timer is started.
        // NB: A local face that loading resolved synchronously has nothing to download, so no timer runs for it.
        if self.font_download_timer_start.get().is_none() && !self.font_download_completed.get() {
            self.font_download_timer_start.set(Some(Instant::now()));
            if self.values.borrow().display() == FontDisplay::Swap {
                self.font_display_period.set(FontDisplayPeriod::Swap);
            }
            self.update_font_display_period(vm);
        }

        if let Some(font_loader) = self.font_loader.get() {
            font_loader.did_request_for_rendering();
        }
        self.state_in_font_display_period()
    }

    fn state_in_font_display_period(&self) -> PendingFontState {
        match self.font_display_period.get() {
            // During this period, if the font face is not loaded, any element attempting to use it must instead
            // render with an invisible fallback font face.
            FontDisplayPeriod::Block => PendingFontState::Invisible,
            // During this period, if the font face is not loaded, any element attempting to use it must instead
            // render with a fallback font face.
            FontDisplayPeriod::Swap => PendingFontState::Visible,
            FontDisplayPeriod::Failure => PendingFontState::Failed,
        }
    }

    /// See [`FontComputer::flush_deferred_style_change_event`].
    fn flush_deferred_style_change_event(&self, vm: &Vm) {
        if let Some(font_computer) = self.font_computer(vm) {
            font_computer.flush_deferred_style_change_event(vm);
        }
    }

    fn invalidate_font_display(&self, vm: &Vm) {
        if let Some(font_computer) = self.font_computer(vm) {
            font_computer.did_load_font(vm, &self.family_name());
        }
    }

    // https://drafts.csswg.org/css-fonts-4/#font-display-timeline
    // NB: What resolve_for_rendering() would answer, without any of what it does to get there: no fetch, no download
    //     timer, no load-event delayer. A frozen cascade records this so that a layout pass can pick the right fallback
    //     for a face still on its timeline without entering the document.
    fn rendering_state_without_requesting(&self) -> PendingFontState {
        if self.font_display_failed.get() || self.status.get() == FontFaceLoadStatus::Error {
            return PendingFontState::Failed;
        }
        if self.status.get() == FontFaceLoadStatus::Loaded {
            return PendingFontState::Visible;
        }

        if self.font_download_timer_start.get().is_some() || self.font_download_completed.get() {
            // NB: The timeline is already running, and the download timer keeps the period current.
            return self.state_in_font_display_period();
        }

        // NB: The timer has not started. Answer with the period the first use would put this face in.
        let (block_period, failure_period_start) = font_display_deadlines(self.values.borrow().display());
        let elapsed = i64::from(self.font_display_time_for_testing.get().unwrap_or(0));
        if failure_period_start.is_some_and(|start| elapsed >= start) {
            PendingFontState::Failed
        } else if elapsed < block_period {
            PendingFontState::Invisible
        } else {
            PendingFontState::Visible
        }
    }

    // https://drafts.csswg.org/css-fonts-4/#font-display-desc
    fn update_font_display_period(&self, vm: &Vm) {
        self.stop_font_download_timer();
        if self.font_download_timer_start.get().is_none()
            || self.font_download_completed.get()
            || matches!(
                self.status.get(),
                FontFaceLoadStatus::Loaded | FontFaceLoadStatus::Error
            )
        {
            return;
        }

        let (block_period, failure_period_start) = font_display_deadlines(self.values.borrow().display());

        let elapsed = self.font_download_elapsed_time();
        let previous_period = self.font_display_period.get();
        let next_deadline =
            if self.font_display_failed.get() || failure_period_start.is_some_and(|start| elapsed >= start) {
                // If the font face is not yet loaded when this period starts, it's marked as a failed load,
                // causing normal font fallback.
                // NB: This failure only affects rendering. The Font Loading API can still finish loading the font.
                self.font_display_period.set(FontDisplayPeriod::Failure);
                self.font_display_failed.set(true);
                self.rendering_typeface.set(None);
                None
            } else if elapsed < block_period {
                self.font_display_period.set(FontDisplayPeriod::Block);
                Some(block_period)
            } else {
                self.font_display_period.set(FontDisplayPeriod::Swap);
                failure_period_start
            };

        if previous_period != self.font_display_period.get() {
            self.invalidate_font_display(vm);
        }
        let Some(next_deadline) = next_deadline else {
            return;
        };
        if self.font_display_time_for_testing.get().is_some() {
            return;
        }
        if self.font_download_timer.borrow().is_none() {
            let timer = CppTimer::create_restartable(EndFontDisplayPeriod { font_face: self.this() });
            *self.font_download_timer.borrow_mut(vm) = Some(timer);
        }
        if let Some(timer) = self.font_download_timer.borrow().as_ref() {
            timer.restart(Duration::from_milliseconds(next_deadline - elapsed));
        }
    }

    fn stop_font_download_timer(&self) {
        if let Some(timer) = self.font_download_timer.borrow().as_ref() {
            timer.stop();
        }
    }

    fn font_download_elapsed_time(&self) -> i64 {
        let start = self
            .font_download_timer_start
            .get()
            .expect("the font download timer has started");
        self.font_display_time_for_testing.get().map_or_else(
            || i64::try_from(start.elapsed().as_millis()).unwrap_or(i64::MAX),
            i64::from,
        )
    }

    pub(crate) fn has_pending_rendering(&self) -> bool {
        self.font_download_timer_start.get().is_some()
            && !self.font_download_completed.get()
            && self.status.get() == FontFaceLoadStatus::Loading
            && !self.font_display_failed.get()
    }

    pub(crate) fn is_pending_rendering_from_cache(&self) -> bool {
        // OPTIMIZATION: Once RequestServer is checking the cache, wait for its result and local font decoding.
        //               Cache misses release the wait before network activity. Bound the wait for requests that
        //               have not reached RequestServer, including pending service worker responses.
        self.has_pending_rendering()
            && self.font_loader.get().is_some_and(|loader| {
                loader.may_finish_from_cache()
                    && (loader.has_started_request()
                        || loader.has_received_font_data()
                        || self.font_download_elapsed_time() < 100)
            })
    }

    /// Sets the time that the font-display timeline of the face reads in place of the time since it started.
    pub(crate) fn set_font_display_time_for_testing(&self, vm: &Vm, milliseconds: u32) {
        self.font_display_time_for_testing.set(Some(milliseconds));
        // NB: Before its timer starts, the period the face's snapshot records is the one this time puts it in.
        if self.font_download_timer_start.get().is_none() {
            self.invalidate_font_display(vm);
        }
        self.update_font_display_period(vm);
    }

    fn set_parsed_font(&self, typeface: Option<Arc<Typeface>>) {
        self.rendering_typeface
            .set(typeface.clone().filter(|_| !self.font_display_failed.get()));
        *self.parsed_font.borrow_mut() = typeface;
    }

    fn load_urls(&self, vm: &Vm) {
        let Some(font_computer) = font_computer_for_font_source(vm, &self.environment) else {
            return;
        };
        let urls = self.urls.borrow().clone();
        if let Some(loader) =
            FontComputer::load_font_face(font_computer, vm, &urls, self.css_connection.get(), self.this())
        {
            self.font_loader.set(Some(loader));
            FontLoader::start_loading_next_source(loader, vm);
        }
    }

    /// Takes in the font that the load of the sources gave, if any did.
    pub(crate) fn did_load_sources(&self, vm: &Vm, typeface: Option<Arc<Typeface>>) {
        // NB: A resident typeface is available to synchronous layout immediately. Keep the
        //     observable load status, promise settlement, and FontFaceSet notifications in
        //     the queued font-loading task.
        self.update_font_display_period(vm);
        self.font_download_completed.set(true);
        self.stop_font_download_timer();
        let succeeded = typeface.is_some();
        self.set_parsed_font(typeface);
        // NB: The typeface is usable from here on, one task before the font-loading task below announces it, so the
        //     selections that met the face pending are stale now rather than then.
        if succeeded
            && self.should_be_registered_with_font_computer()
            && let Some(font_computer) = self.font_computer(vm)
        {
            font_computer.did_load_font(vm, &self.family_name());
        }
        self.did_load_urls(vm, succeeded);
    }

    fn fulfill_status_promise(&self, vm: &Vm) {
        // NB: A FontFace that script has not asked for its promise creates it already settled.
        if let Some(promise) = self.font_status_promise.get() {
            promise.resolve(vm, self.this());
        }
    }

    fn reject_status_promise(&self, vm: &Vm, reason: Exception) {
        if self.load_status() == FontFaceLoadStatus::Error {
            return;
        }
        if let Some(promise) = self.font_status_promise.get() {
            promise.reject_with_exception(vm, reason);
            promise.mark_as_handled(vm);
        }
        self.status.set(FontFaceLoadStatus::Error);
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
            set.font_finished_loading(vm, self.this(), succeeded);
        }
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-load
    fn load_without_promise(&self, vm: &Vm) {
        // OPTIMIZATION: Styling can initiate the load without exposing a FontFace or its promise.
        // 1. Let font face be the FontFace object on which this method was called.

        // 2. If font face’s [[Urls]] slot is null, or its status attribute is anything other than "unloaded",
        //    return font face’s [[FontStatusPromise]] and abort these steps.
        if !self.has_urls() || self.load_status() != FontFaceLoadStatus::Unloaded {
            return;
        }

        // 3. Otherwise, set font face’s status attribute to "loading", return font face’s [[FontStatusPromise]],
        //    and continue executing the rest of this algorithm asynchronously.
        self.status.set(FontFaceLoadStatus::Loading);

        // AD-HOC: Switch the containing FontFaceSets to "loading" for URL-backed fonts too, mirroring the step the
        //         constructor performs for BufferSource-backed fonts.
        // Spec issue: https://github.com/w3c/csswg-drafts/issues/13235
        with_temporary_execution_context_and_callbacks(self.realm(), || {
            for set in self.containing_sets(vm).values().iter() {
                set.font_started_loading(vm, self.this());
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
        self.load_urls(vm);
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-load
    fn did_load_urls(&self, vm: &Vm, succeeded: bool) {
        // 5. When the load operation completes, successfully or not, queue a task to run the following steps
        //    synchronously:
        queue_a_global_task(
            vm,
            self.realm().global_object(),
            TaskSource::FontLoading,
            (self.this(), succeeded),
            |vm, (font_face, succeeded)| {
                font_face.flush_deferred_style_change_event(vm);
                with_temporary_execution_context_and_callbacks(font_face.realm(), || {
                    // 1. If the attempt to load fails, reject font face’s [[FontStatusPromise]] with a DOMException
                    //    whose name is "NetworkError" and set font face’s status attribute to "error".
                    if !succeeded {
                        // NB: reject_status_promise() also marks the promise as handled: A font that fails to load must
                        //     not surface an unhandled rejection on a page that never looks at the FontFace API.
                        font_face.reject_status_promise(vm, failed_to_load_font());
                        font_face.invalidate_font_display(vm);

                        font_face.did_finish_loading_in_containing_sets(vm, false);
                    }
                    // 2. Otherwise, font face now represents the loaded font; fulfill font face’s [[FontStatusPromise]]
                    //    with font face and set font face’s status attribute to "loaded".
                    else {
                        font_face.status.set(FontFaceLoadStatus::Loaded);
                        font_face.fulfill_status_promise(vm);
                        font_face.register_with_font_computer(vm);

                        font_face.did_finish_loading_in_containing_sets(vm, true);
                    }

                    font_face.font_loader.set(None);
                });
            },
        );
    }

    // https://drafts.csswg.org/css-font-loading/#font-face-constructor
    fn did_load_data(&self, vm: &Vm, error_message: Option<Utf16String>) {
        // 3. When this is completed, successfully or not, queue a task to run the following steps synchronously:
        queue_a_global_task(
            vm,
            self.realm().global_object(),
            TaskSource::FontLoading,
            (self.this(), error_message),
            |vm, (font_face, error_message)| {
                font_face.flush_deferred_style_change_event(vm);
                with_temporary_execution_context_and_callbacks(font_face.realm(), || {
                    // 1. If the load was successful, font face now represents the parsed font;
                    //    fulfill font face’s [[FontStatusPromise]] with font face, and set its status attribute to
                    //    "loaded".
                    // FIXME: Are we supposed to set the properties of the FontFace based on the loaded vector font?
                    let Some(error_message) = error_message else {
                        font_face.status.set(FontFaceLoadStatus::Loaded);
                        font_face.fulfill_status_promise(vm);
                        font_face.register_with_font_computer(vm);

                        font_face.did_finish_loading_in_containing_sets(vm, true);
                        return;
                    };

                    // 2. Otherwise, reject font face’s [[FontStatusPromise]] with a DOMException named "SyntaxError"
                    //    and set font face’s status attribute to "error".
                    font_face.reject_status_promise(vm, Exception::Dom("SyntaxError", error_message));

                    font_face.did_finish_loading_in_containing_sets(vm, false);
                });
            },
        );
    }

    // https://drafts.csswg.org/css-font-loading/#font-face-constructor
    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        family: Utf16String,
        source: DOMStringOrBufferSource,
        descriptors: FontFaceDescriptors,
    ) -> WebIdlResult<Ref<Self>> {
        let vm = cx.vm();

        // 1. Let font face be a fresh FontFace object. Set font face’s status attribute to "unloaded",
        //    Set its internal [[FontStatusPromise]] slot to a fresh pending Promise object.
        // NB: The promise is of the principal realm, as script of every world shares the font face.
        let environment = settings_object_of_realm(vm, cx.realm());
        let realm = environment.realm();
        let font_face = Self::create(vm, environment, false);
        font_face
            .font_status_promise
            .set(Some(StoredPromise::create(vm, realm)));

        //    Parse the family argument, and the members of the descriptors argument,
        //    according to the grammars of the corresponding descriptors of the CSS @font-face rule.
        //    If the source argument is a CSSOMString, parse it according to the grammar of the CSS src descriptor of the @font-face rule.
        //    If any of them fail to parse correctly, reject font face’s [[FontStatusPromise]] with a DOMException named "SyntaxError",
        //    set font face’s corresponding attributes to the empty string, and set font face’s status attribute to "error".
        //    Otherwise, set font face’s corresponding attributes to the serialization of the parsed values.
        let invalid = |name: &str| Exception::dom("SyntaxError", &format!("FontFace constructor: Invalid {name}"));
        let length = font_face.length_resolution_context(vm);
        let try_set_descriptor = |descriptor: FontFaceDescriptor, string: &Utf16String| match parse_value_for_descriptor(
            at_rule_id::FONT_FACE,
            descriptor.name(),
            string,
        ) {
            Some(value) => font_face.values.borrow_mut().apply(descriptor, &value, &length),
            None => font_face.reject_status_promise(vm, invalid(descriptor.name())),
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
        if let DOMStringOrBufferSource::DOMString(source) = &source {
            parsed_source = parse_value_for_descriptor(at_rule_id::FONT_FACE, "src", source);
            if parsed_source.is_none() {
                font_face.reject_status_promise(vm, invalid("src"));
            }
        }

        //    Return font face. If font face’s status is "error", terminate this algorithm;
        //    otherwise, complete the rest of these steps asynchronously.
        // FIXME: Do the rest of this asynchronously.
        if font_face.load_status() == FontFaceLoadStatus::Error {
            return Ok(font_face);
        }

        // 2. If the source argument was a CSSOMString, set font face’s internal [[Urls]] slot to the string.
        //    If the source argument was a BinaryData, set font face’s internal [[Data]] slot to the passed argument.
        match source {
            DOMStringOrBufferSource::DOMString(_) => {
                let parsed_source = parsed_source.expect("a source that does not parse is an error");
                *font_face.urls.borrow_mut() = loadable_font_sources(&parsed_source);
            }
            DOMStringOrBufferSource::BufferSource(source) => {
                // SAFETY: Copying the bytes neither runs script nor allocates a cell.
                *font_face.data.borrow_mut() = unsafe { source.with_bytes(|bytes| Box::from(bytes)) };
            }
        }

        if font_face.data.borrow().is_empty() && !font_face.has_urls() {
            font_face.reject_status_promise(
                vm,
                Exception::dom("SyntaxError", "FontFace constructor: Invalid font source"),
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
                with_temporary_execution_context_and_callbacks(font_face.realm(), || {
                    // 1. Set font face’s status attribute to "loading".
                    font_face.status.set(FontFaceLoadStatus::Loading);

                    // 2. For each FontFaceSet font face is in:
                    for set in font_face.containing_sets(vm).values().iter() {
                        // 1. If the FontFaceSet’s [[LoadingFonts]] list is empty, switch the FontFaceSet to loading.
                        // 2. Append font face to the FontFaceSet’s [[LoadingFonts]] list.
                        set.font_started_loading(vm, font_face);
                    }

                    // 3. Asynchronously, attempt to parse the data in it as a font.
                    //    When this is completed, successfully or not, queue a task to run the following steps synchronously:
                    // NB: did_load_data() implements the steps of that task.
                    let data = font_face.data.take();
                    load_font(vm, &data, None, font_face);
                });
            },
        );

        Ok(font_face)
    }

    // https://drafts.csswg.org/css-font-loading/#fontface-interface
    fn set_descriptor(
        &self,
        cx: &BrandedCallContext<'_>,
        descriptor: FontFaceDescriptor,
        string: &Utf16String,
    ) -> WebIdlResult<()> {
        // On setting, parse the string according to the grammar for the corresponding @font-face descriptor.
        // If it does not match the grammar, throw a SyntaxError; otherwise, set the attribute to the serialization of
        // the parsed value.
        let Some(value) = parse_value_for_descriptor(at_rule_id::FONT_FACE, descriptor.name(), string) else {
            return Err(Exception::dom(
                "SyntaxError",
                &format!(
                    "FontFace.{} setter: Invalid descriptor value",
                    attribute_name(descriptor)
                ),
            ));
        };
        let vm = cx.vm();
        if let Some(connection) = self.css_connection.get() {
            let sheet = connection.sheet();
            let rule = sheet
                .materialized_rule(connection.rule.rule)
                .expect("a connected rule is in its style sheet");
            set_font_face_rule_descriptor(cx, sheet, &rule, descriptor, &value);
            handle_descriptor_change(vm, sheet, &rule, false, descriptor.affects_font_matching());
        }
        self.flush_deferred_style_change_event(vm);

        let registered_font_computer = || {
            self.should_be_registered_with_font_computer()
                .then(|| self.font_computer(vm))
                .flatten()
        };

        // The family, style, weight and width are the key the font computer files the face under.
        let changes_matching_key = descriptor.affects_font_matching();
        if changes_matching_key && let Some(font_computer) = registered_font_computer() {
            font_computer.unregister_font_face(vm, self.this());
        }

        let length = self.length_resolution_context(vm);
        self.values.borrow_mut().apply(descriptor, &value, &length);
        if descriptor == FontFaceDescriptor::Display {
            self.update_font_display_period(vm);
        }

        if let Some(font_computer) = registered_font_computer() {
            if changes_matching_key {
                font_computer.register_font_face(vm, self.this());
            } else if descriptor != FontFaceDescriptor::Display {
                font_computer.did_load_font(vm, &self.family_name());
            }
        }
        Ok(())
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-family
    pub(crate) fn family(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.descriptor(FontFaceDescriptor::Family))
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-family
    pub(crate) fn set_family(&self, cx: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
        self.set_descriptor(cx, FontFaceDescriptor::Family, &value)
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-style
    pub(crate) fn style(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.descriptor(FontFaceDescriptor::Style))
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-style
    pub(crate) fn set_style(&self, cx: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
        self.set_descriptor(cx, FontFaceDescriptor::Style, &value)
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-weight
    pub(crate) fn weight(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.descriptor(FontFaceDescriptor::Weight))
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-weight
    pub(crate) fn set_weight(&self, cx: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
        self.set_descriptor(cx, FontFaceDescriptor::Weight, &value)
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-stretch
    pub(crate) fn stretch(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.descriptor(FontFaceDescriptor::Stretch))
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-stretch
    pub(crate) fn set_stretch(&self, cx: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
        self.set_descriptor(cx, FontFaceDescriptor::Stretch, &value)
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-unicoderange
    pub(crate) fn unicode_range(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.descriptor(FontFaceDescriptor::UnicodeRange))
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-unicoderange
    pub(crate) fn set_unicode_range(&self, cx: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
        self.set_descriptor(cx, FontFaceDescriptor::UnicodeRange, &value)
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-featuresettings
    pub(crate) fn feature_settings(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.descriptor(FontFaceDescriptor::FeatureSettings))
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-featuresettings
    pub(crate) fn set_feature_settings(&self, cx: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
        self.set_descriptor(cx, FontFaceDescriptor::FeatureSettings, &value)
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-variationsettings
    pub(crate) fn variation_settings(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.descriptor(FontFaceDescriptor::VariationSettings))
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-variationsettings
    pub(crate) fn set_variation_settings(&self, cx: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
        self.set_descriptor(cx, FontFaceDescriptor::VariationSettings, &value)
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-display
    pub(crate) fn display(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.descriptor(FontFaceDescriptor::Display))
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-display
    pub(crate) fn set_display(&self, cx: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
        self.set_descriptor(cx, FontFaceDescriptor::Display, &value)
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-ascentoverride
    pub(crate) fn ascent_override(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.descriptor(FontFaceDescriptor::AscentOverride))
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-ascentoverride
    pub(crate) fn set_ascent_override(&self, cx: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
        self.set_descriptor(cx, FontFaceDescriptor::AscentOverride, &value)
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-descentoverride
    pub(crate) fn descent_override(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.descriptor(FontFaceDescriptor::DescentOverride))
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-descentoverride
    pub(crate) fn set_descent_override(&self, cx: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
        self.set_descriptor(cx, FontFaceDescriptor::DescentOverride, &value)
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-linegapoverride
    pub(crate) fn line_gap_override(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.descriptor(FontFaceDescriptor::LineGapOverride))
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-linegapoverride
    pub(crate) fn set_line_gap_override(&self, cx: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
        self.set_descriptor(cx, FontFaceDescriptor::LineGapOverride, &value)
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-sizeadjust
    pub(crate) fn size_adjust(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.descriptor(FontFaceDescriptor::SizeAdjust))
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-sizeadjust
    pub(crate) fn set_size_adjust(&self, cx: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
        self.set_descriptor(cx, FontFaceDescriptor::SizeAdjust, &value)
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-status
    pub(crate) fn status(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<FontFaceLoadStatus> {
        Ok(self.load_status())
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontface-load
    pub(crate) fn load<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Promise<'w>> {
        Ok(self.load_font_face(cx.vm()).load(cx))
    }

    pub(crate) fn load_font_face(&self, vm: &Vm) -> StoredPromise {
        self.load_without_promise(vm);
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
        let realm = self.realm();
        with_temporary_execution_context_and_callbacks(realm, || {
            let promise = StoredPromise::create(vm, realm);
            self.font_status_promise.set(Some(promise));
            match self.load_status() {
                FontFaceLoadStatus::Unloaded | FontFaceLoadStatus::Loading => {}
                FontFaceLoadStatus::Loaded => promise.resolve(vm, self.this()),
                FontFaceLoadStatus::Error => {
                    promise.reject_with_exception(vm, failed_to_load_font());
                    promise.mark_as_handled(vm);
                }
            }
            promise
        })
    }
}

fn failed_to_load_font() -> Exception {
    Exception::dom("NetworkError", "Failed to load font")
}

/// The name of the attribute that reflects a descriptor.
fn attribute_name(descriptor: FontFaceDescriptor) -> &'static str {
    match descriptor {
        FontFaceDescriptor::Family => "family",
        FontFaceDescriptor::Style => "style",
        FontFaceDescriptor::Weight => "weight",
        FontFaceDescriptor::Stretch => "stretch",
        FontFaceDescriptor::UnicodeRange => "unicodeRange",
        FontFaceDescriptor::FeatureSettings => "featureSettings",
        FontFaceDescriptor::VariationSettings => "variationSettings",
        FontFaceDescriptor::Display => "display",
        FontFaceDescriptor::AscentOverride => "ascentOverride",
        FontFaceDescriptor::DescentOverride => "descentOverride",
        FontFaceDescriptor::LineGapOverride => "lineGapOverride",
        FontFaceDescriptor::SizeAdjust => "sizeAdjust",
    }
}

/// The deadlines of a font-display value in milliseconds: when its block period ends, and when its failure period
/// starts, if it has one.
// INTEROP: Use WebKit's timeouts: 3 seconds for auto/block, 100 milliseconds for fallback/optional,
//          and a further 3 seconds of swapping for fallback. Blink also uses no block period for swap.
fn font_display_deadlines(font_display: FontDisplay) -> (i64, Option<i64>) {
    match font_display {
        FontDisplay::Auto | FontDisplay::Block => (3000, None),
        FontDisplay::Swap => (0, None),
        FontDisplay::Fallback => (100, Some(3100)),
        FontDisplay::Optional => (100, Some(100)),
    }
}

/// End the current font display period, https://drafts.csswg.org/css-fonts-4/#font-display-desc
#[derive(Clone, Copy, Trace)]
struct EndFontDisplayPeriod {
    font_face: Ref<FontFace>,
}

impl WaitingSteps for EndFontDisplayPeriod {
    fn run(self, vm: &Vm) {
        let Self { font_face } = self;
        font_face.flush_deferred_style_change_event(vm);
        font_face.update_font_display_period(vm);
    }
}
