/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The loads of a font computer: one for each list of sources that font faces share, which tries the sources in order
//! until one gives a font, and tells the faces that wait for it.

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::ptr::{NonNull, null, null_mut};
use std::rc::Rc;
use std::sync::Arc;

use libgfx_rust::font_data::FontData;
use libgfx_rust::font_database::FontDatabase;
use libgfx_rust::typeface::Typeface;
use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, MarkedVec, Trace, Vm};
use libweb_rust::dom::document_load_event_delayer::DocumentLoadEventDelayer;
use libweb_rust::fonts::LoadableFontSource;

use super::font_computer::FontComputer;
use super::font_face::{CssConnectionRef, FontFace};
use crate::bindings::cpp_cell::vm_of_cell;
use crate::bindings::interface::Ref;
use crate::dom::document::CppDocument;
use crate::fetch::fetching::{ProcessResponseConsumeBody, ProcessResponseConsumeBodySteps};
use crate::fetch::infrastructure::fetch_controller::CppFetchController;
use crate::fetch::infrastructure::http::response_view::CppResponseView;
use crate::fetch::infrastructure::http::responses::BodyBytes;

unsafe extern "C" {
    /// Fetches the URL of `source`, the style value of a font source, for a rule of the style sheet whose
    /// CSS::StyleSheetState is `sheet`, or for no style sheet, and passes the response to `steps`. Answers the fetch
    /// controller, or null where the URL does not parse.
    fn web_css_fetch_font(
        environment: *mut c_void,
        sheet: *const c_void,
        source: *const c_void,
        steps: *mut c_void,
    ) -> *mut c_void;
    /// Runs web_css_font_unpacking_run() on the thread pool, and then web_css_font_unpacking_finish() with `cell` on this
    /// thread, with `document` as the one that its Window shows. Keeps both alive for that long.
    fn web_css_unpack_font_on_thread_pool(unpacking: *mut c_void, document: *mut c_void, cell: *mut c_void);
}

// OPTIMIZATION: Decompressing a WOFF2 font of up to 128 KiB takes about a millisecond. That is less than the main
//               thread may take to pick up the result of a decompression on the thread pool, as that waits for whatever
//               task is running then.
const MAXIMUM_SIZE_OF_WOFF2_FONT_TO_DECOMPRESS_ON_MAIN_THREAD: usize = 128 * 1024;

/// What waits for a font to load from its data.
pub(crate) trait WaitsForFont: Sized + 'static {
    fn did_load_font(this: Gc<EmbedderCell<Self>>, vm: &Vm, typeface: Result<Arc<Typeface>, &str>);
}

/// A font file that is unpacked on the thread pool.
pub struct FontUnpacking {
    file: Vec<u8>,
    font_data: Result<FontData, &'static str>,
    did_load_font: unsafe fn(*mut c_void, Result<Arc<Typeface>, &'static str>),
}

/// https://drafts.csswg.org/css-fonts-4/#fetch-a-font
/// 2. ISSUE: Load a font from stream according to its type.
/// Loads a font from `data` for `waiting`, which hears of it before this returns, or later where the font is unpacked on
/// the thread pool.
// NB: The type is the one the data has, whatever the response's Content-Type says.
pub(crate) fn load_font<T: WaitsForFont>(data: &[u8], document: Option<&CppDocument>, waiting: Gc<EmbedderCell<T>>) {
    /// # Safety
    /// `cell` must be a live cell of this type.
    unsafe fn did_load_font<T: WaitsForFont>(cell: *mut c_void, typeface: Result<Arc<Typeface>, &'static str>) {
        // SAFETY: Guaranteed by the caller.
        let (vm, waiting) = unsafe { (vm_of_cell(cell), Gc::from_non_null(NonNull::new_unchecked(cell.cast()))) };
        T::did_load_font(waiting, vm, typeface);
    }

    let cell = waiting.as_ptr().cast();
    if !data.starts_with(b"wOF2") || data.len() <= MAXIMUM_SIZE_OF_WOFF2_FONT_TO_DECOMPRESS_ON_MAIN_THREAD {
        let typeface = FontData::unpack(data).and_then(|font_data| font_data.typeface_for_page(0));
        // SAFETY: The caller passes the live cell that waits.
        unsafe { did_load_font::<T>(cell, typeface) };
        return;
    }

    let unpacking = Box::new(FontUnpacking {
        file: data.to_vec(),
        font_data: Err("The font is not unpacked yet"),
        did_load_font: did_load_font::<T>,
    });
    let document = document.map_or(null_mut(), CppDocument::as_ptr);
    // SAFETY: The document and the cell are live, and LibWeb takes the unpacking over.
    unsafe { web_css_unpack_font_on_thread_pool(Box::into_raw(unpacking).cast(), document, cell) };
}

/// Unpacks the font file, on a thread of the thread pool.
#[unsafe(no_mangle)]
pub extern "C" fn web_css_font_unpacking_run(unpacking: &mut FontUnpacking) {
    unpacking.font_data = FontData::unpack(&unpacking.file);
}

/// Loads the font that was unpacked, and tells the cell that waits for it.
///
/// # Safety
/// `unpacking` must be the unpacking that load_font() handed over with `cell`, which the caller gives up, and the cell
/// must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_css_font_unpacking_finish(unpacking: *mut FontUnpacking, cell: *mut c_void) {
    // SAFETY: Guaranteed by the caller.
    let unpacking = unsafe { Box::from_raw(unpacking) };
    let typeface = unpacking.font_data.and_then(|font_data| font_data.typeface_for_page(0));
    // SAFETY: The unpacking comes with the function for the type of the cell.
    unsafe { (unpacking.did_load_font)(cell, typeface) };
}

/// Destroys an unpacking that nothing waits for any more, on any thread.
///
/// # Safety
/// `unpacking` must be null or a live unpacking, which the caller gives up.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_css_font_unpacking_destroy(unpacking: *mut FontUnpacking) {
    if !unpacking.is_null() {
        // SAFETY: Guaranteed by the caller.
        drop(unsafe { Box::from_raw(unpacking) });
    }
}

#[derive(Trace)]
pub(crate) struct FontLoader {
    font_computer: Gc<EmbedderCell<FontComputer>>,
    /// The rule that the sources come from, if any, which the face that asked for them first can have left since.
    connection: Option<CssConnectionRef>,
    #[gc(untraced)]
    sources: Rc<[LoadableFontSource]>,
    next_source: Cell<usize>,
    #[gc(untraced)]
    typeface: RefCell<Option<Arc<Typeface>>>,
    fetch_controller: GcRefCell<Option<CppFetchController>>,
    subscribers: GcRefCell<Vec<Ref<FontFace>>>,
    has_received_font_data: Cell<bool>,
    has_completed: Cell<bool>,
    #[gc(untraced)]
    document_load_event_delayer: RefCell<Option<DocumentLoadEventDelayer>>,
}

// NB: Style sheets share state with the whole document's style without synchronization.
static FONT_LOADER_CLASS: EmbedderClass<FontLoader> = EmbedderClass::new("FontLoader").traced_on_owner_thread_only();

impl EmbedderValue for FontLoader {
    const CLASS: &'static EmbedderClass<Self> = &FONT_LOADER_CLASS;
}

pub(crate) type FontLoaderRef = Gc<EmbedderCell<FontLoader>>;

impl FontLoader {
    pub(crate) fn create(
        vm: &Vm,
        font_computer: Gc<EmbedderCell<FontComputer>>,
        connection: Option<CssConnectionRef>,
        sources: Rc<[LoadableFontSource]>,
        subscriber: Ref<FontFace>,
    ) -> FontLoaderRef {
        FONT_LOADER_CLASS.allocate(vm, |_| Self {
            font_computer,
            connection,
            sources,
            next_source: Cell::new(0),
            typeface: RefCell::new(None),
            fetch_controller: GcRefCell::new(None),
            subscribers: GcRefCell::new(vec![subscriber]),
            has_received_font_data: Cell::new(false),
            has_completed: Cell::new(false),
            document_load_event_delayer: RefCell::new(None),
        })
    }

    /// Tells the font face once the load has completed, which is at once where it has already.
    pub(crate) fn subscribe(&self, vm: &Vm, font_face: Ref<FontFace>) {
        if self.has_completed.get() {
            let typeface = self.typeface.borrow().clone();
            font_face.did_load_sources(vm, typeface);
            return;
        }
        self.subscribers.borrow_mut(vm).push(font_face);
    }

    fn is_loading(&self) -> bool {
        self.fetch_controller.borrow().is_some() && self.typeface.borrow().is_none()
    }

    pub(crate) fn may_finish_from_cache(&self) -> bool {
        self.fetch_controller
            .borrow()
            .as_ref()
            .is_none_or(|controller| !controller.requires_network())
    }

    pub(crate) fn has_started_request(&self) -> bool {
        self.fetch_controller
            .borrow()
            .as_ref()
            .is_some_and(CppFetchController::has_started_request)
    }

    pub(crate) fn has_received_font_data(&self) -> bool {
        self.has_received_font_data.get()
    }

    pub(crate) fn did_request_for_rendering(&self) {
        // INTEROP: Delay the document load event til the fetch for this font has settled. Blink, Gecko, and WebKit all
        //          keep the document from completing while a font load requested for rendering is pending — so pages
        //          that measure font-dependent geometry in a load-event handler see the loaded font, not a fallback.
        if !self.is_loading() || self.document_load_event_delayer.borrow().is_some() {
            return;
        }
        if let Some(document) = self.font_computer.document() {
            let document = NonNull::from(document.cell());
            // SAFETY: The document is live, and documents are only used on the main thread.
            let delayer = unsafe { DocumentLoadEventDelayer::for_document_cell(document) };
            *self.document_load_event_delayer.borrow_mut() = Some(delayer);
        }
    }

    fn take_next_source(&self) -> Option<&LoadableFontSource> {
        let source = self.sources.get(self.next_source.get())?;
        self.next_source.set(self.next_source.get() + 1);
        Some(source)
    }

    pub(crate) fn start_loading_next_source(this: FontLoaderRef, vm: &Vm) {
        // A loader that has settled must not consume another source: its typeface is final, and fetching a
        // further src would replace it after subscribers already saw the settled one. load_font_face()
        // hands back an existing loader for a shared source list, so a second FontFace can reach here after
        // the first one finished.
        if this.has_completed.get() {
            return;
        }

        if this
            .fetch_controller
            .borrow()
            .as_ref()
            .is_some_and(CppFetchController::is_ongoing)
        {
            return;
        }

        loop {
            // https://drafts.csswg.org/css-fonts-4/#src-desc
            // NB: Try local names and URLs in source order, continuing after an unavailable face.
            let Some(source) = this.take_next_source() else {
                Self::font_did_load_or_fail(this, vm, None);
                return;
            };
            if let Some(name) = source.local_name() {
                let typeface = FontDatabase::of_process().provider.typeface_by_local_name(&name);
                if typeface.is_some() {
                    Self::font_did_load_or_fail(this, vm, typeface);
                    return;
                }
                continue;
            }

            // https://drafts.csswg.org/css-fonts-4/#fetch-a-font
            // To fetch a font given a selected <url> url for @font-face rule, fetch url, with ruleOrDeclaration being
            // rule, destination "font", CORS mode "cors", and processResponse being the following steps given response
            // res and null, failure or a byte stream stream:
            this.has_received_font_data.set(false);
            let steps = ProcessResponseConsumeBodySteps::new(vm, ProcessFontResponse(this));
            let environment = this.font_computer.relevant_settings_object();
            let sheet = this.connection.map_or(null(), |connection| connection.sheet().state());
            // SAFETY: The settings object, the sheet, the source and the steps are live.
            let controller =
                unsafe { web_css_fetch_font(environment.as_ptr(), sheet, source.as_ptr(), steps.as_ptr()) };
            // SAFETY: LibWeb answers a live fetch controller, or null.
            let controller = (!controller.is_null()).then(|| unsafe { CppFetchController::from_raw(controller) });
            let is_fetching = controller.is_some();
            *this.fetch_controller.borrow_mut(vm) = controller;

            if is_fetching || this.has_completed.get() {
                return;
            }
        }
    }

    fn current_source_did_fail(this: FontLoaderRef, vm: &Vm) {
        // NB: If we have other sources available, try the next one.
        if this.next_source.get() == this.sources.len() {
            Self::font_did_load_or_fail(this, vm, None);
        } else {
            this.fetch_controller.borrow_mut(vm).take();
            Self::start_loading_next_source(this, vm);
        }
    }

    fn font_did_load_or_fail(this: FontLoaderRef, vm: &Vm, typeface: Option<Arc<Typeface>>) {
        *this.typeface.borrow_mut() = typeface.clone();
        this.has_completed.set(true);
        let delayer = this.document_load_event_delayer.borrow_mut().take();
        drop(delayer);
        // Each subscriber publishes its now-loaded FontFace to FontComputer. The face's complete
        // descriptors are needed to compare the old and new selections, so invalidation happens there.
        let subscribers = MarkedVec::new(vm);
        subscribers.extend_from_slice(&this.subscribers.borrow());
        this.subscribers.borrow_mut(vm).clear();
        for font_face in subscribers.values().iter() {
            font_face.did_load_sources(vm, typeface.clone());
        }
        this.fetch_controller.borrow_mut(vm).take();
    }
}

impl WaitsForFont for FontLoader {
    fn did_load_font(this: FontLoaderRef, vm: &Vm, typeface: Result<Arc<Typeface>, &str>) {
        match typeface {
            Ok(typeface) => Self::font_did_load_or_fail(this, vm, Some(typeface)),
            Err(_) => Self::current_source_did_fail(this, vm),
        }
    }
}

/// The processResponse steps of the fetch of a font, https://drafts.csswg.org/css-fonts-4/#fetch-a-font
#[derive(Trace)]
struct ProcessFontResponse(FontLoaderRef);

impl ProcessResponseConsumeBody for ProcessFontResponse {
    fn process_response(&self, vm: &Vm, _: &CppResponseView, stream: BodyBytes<'_>) {
        // 1. If stream is null, return.
        // 2. Load a font from stream according to its type.
        let loader = self.0;
        let Some(data) = stream.byte_sequence() else {
            FontLoader::current_source_did_fail(loader, vm);
            return;
        };
        loader.has_received_font_data.set(true);
        load_font(data, loader.font_computer.document(), loader);
    }
}
