/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The find-in-page session of a page, https://html.spec.whatwg.org/multipage/interaction.html#find-in-page: the query,
//! which of its matches is the active one, and the dim of the page around its matches.
//!
//! The state of a page holds it once the page is first searched. Each document keeps the matches in it, see
//! dom/find_in_page.rs of libweb_rust.

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use ak::time::{Duration, MonotonicTime};
use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, MarkedVec, Trace, Vm};
use liburl_rust::url::ExcludeFragment;
use libweb_rust::dom::bindings::OnMainThreadByContract;
use libweb_rust::dom::cssom_view::{self, ScrollLayoutUpdate};
use libweb_rust::dom::find_in_page::{self, FoundRange, SearchFrom};
use libweb_rust::html::scroll_into_view::{ScrollIntoViewAlignment, ScrollIntoViewMode, ScrollIntoViewTarget};

use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class, vm_of_cell};
use crate::bindings::lent_string::LentUtf16String;
use crate::bindings::promise::WaitingSteps;
use crate::dom::document::{CppDocument, WeakCppDocument, document_from};
use crate::html::navigable_scrolling::scroll_into_view::scroll_a_target_into_view;
use crate::html::navigable_scrolling::{ScrollBehavior, request_repaint};
use crate::page::state::{PageState, PageStateRef};
use crate::platform::timer::CppTimer;

/// The documents of the page that find-in-page starts from, as C++ writes them.
#[repr(C)]
struct SearchedDocuments {
    /// The active document of the page's traversable, or null where this process does not host it.
    active_document: *mut c_void,
    /// The active document of the navigable the user is in, or null where this process does not host it.
    focused_document: *mut c_void,
}

unsafe extern "C" {
    /// Calls back with each document that find-in-page searches: the active document, and then those of the navigables
    /// nested in it that this process hosts, in tree order.
    fn web_page_documents_to_search(
        page: *mut c_void,
        documents: &mut SearchedDocuments,
        context: *mut c_void,
        append: unsafe extern "C" fn(*mut c_void, NonNull<c_void>),
    );
    fn web_page_animates_find_in_page_dim(page: *mut c_void) -> bool;
}

const ANIMATION_FRAME_INTERVAL: Duration = Duration::from_milliseconds(16);
const DIM_FADE_DURATION: Duration = Duration::from_milliseconds(200);
const CURRENT_MATCH_BOUNCE_DURATION: Duration = Duration::from_milliseconds(120);

#[derive(Clone)]
struct Query {
    string: Utf16String,
    is_case_sensitive: bool,
    highlights_all_matches: bool,
    dims_page: bool,
}

/// A query as C++ passes it. Laid out as FindInPageQueryABI in Page/Page.cpp.
#[repr(C)]
pub struct LentQuery<'a> {
    string: LentUtf16String<'a>,
    is_case_sensitive: bool,
    highlights_all_matches: bool,
    dims_page: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SearchDirection {
    Forward,
    Backward,
}

/// Laid out as Page::FindInPageStep.
#[repr(u8)]
#[allow(dead_code, reason = "C++ passes the variants")]
#[derive(Clone, Copy)]
pub enum FindInPageStep {
    NextMatch,
    PreviousMatch,
    End,
}

/// Laid out as FindInPageResultABI in Page/Page.cpp.
#[repr(C)]
#[derive(Default)]
pub struct FindInPageResult {
    current_match_index: usize,
    total_match_count: usize,
    has_total_match_count: bool,
}

/// How a document is painted for find-in-page. Laid out as Page::FindInPageDim.
#[repr(C)]
pub struct FindInPageDim {
    is_dimmed: bool,
    is_fading: bool,
    opacity: f32,
    current_match_scale: f32,
}

/// An animation this thread runs with a timer that asks for each of its frames.
#[derive(Trace)]
struct Animation {
    #[gc(untraced)]
    duration: Duration,
    #[gc(untraced)]
    start_time: Cell<Option<MonotonicTime>>,
    timer: GcRefCell<Option<CppTimer>>,
}

impl Animation {
    fn new(duration: Duration) -> Self {
        Self {
            duration,
            start_time: Cell::new(None),
            timer: GcRefCell::new(None),
        }
    }

    fn is_running(&self) -> bool {
        self.start_time.get().is_some()
    }

    fn progress(&self) -> Option<f32> {
        let elapsed = MonotonicTime::now() - self.start_time.get()?;
        Some((elapsed.to_milliseconds() as f32 / self.duration.to_milliseconds() as f32).clamp(0.0, 1.0))
    }

    fn start(&self, vm: &Vm, steps: impl WaitingSteps) {
        self.start_time.set(Some(MonotonicTime::now()));
        let timer = self
            .timer
            .borrow_mut(vm)
            .get_or_insert_with(|| CppTimer::create_repeating(steps))
            .clone();
        timer.restart(ANIMATION_FRAME_INTERVAL);
    }

    fn stop(&self) {
        self.start_time.set(None);
        let timer = self.timer.borrow().clone();
        if let Some(timer) = timer {
            timer.stop();
        }
    }

    /// Asks for the frame of `document` that shows the animation now, which ends once its time is up.
    fn advance(&self, document: Option<CppDocument>) {
        let is_over = self
            .start_time
            .get()
            .is_none_or(|start_time| MonotonicTime::now() - start_time >= self.duration);
        if document.is_none() || is_over {
            self.stop();
        }
        if let Some(document) = document {
            request_repaint(&document);
        }
    }
}

#[derive(Trace)]
pub(crate) struct FindInPage {
    page: CppCell,
    match_index: Cell<usize>,
    #[gc(untraced = "it holds no GC cells")]
    last_query: RefCell<Option<Query>>,
    /// The URL of the document the last query searched, without its fragment.
    #[gc(untraced = "it holds no GC cells")]
    last_url: RefCell<String>,
    #[gc(untraced = "it holds weak references only")]
    active_match_document: RefCell<Option<WeakCppDocument>>,
    #[gc(untraced = "it holds weak references only")]
    highlighted_documents: RefCell<Vec<WeakCppDocument>>,
    #[gc(untraced = "it holds weak references only")]
    dimmed_document: RefCell<Option<WeakCppDocument>>,
    #[gc(untraced = "it holds weak references only")]
    dim_fade_document: RefCell<Option<WeakCppDocument>>,
    dim_fade: Animation,
    dim_fade_start_opacity: Cell<f32>,
    clears_highlighted_matches_after_dim_fade: Cell<bool>,
    current_match_bounce: Animation,
    #[gc(untraced)]
    current_match_bounce_request_time: Cell<Option<MonotonicTime>>,
    deferred_current_match_bounce_timer: GcRefCell<Option<CppTimer>>,
}

static FIND_IN_PAGE_CLASS: EmbedderClass<FindInPage> = EmbedderClass::new("FindInPage");

impl EmbedderValue for FindInPage {
    const CLASS: &'static EmbedderClass<Self> = &FIND_IN_PAGE_CLASS;
}

fn on_main_thread() -> OnMainThreadByContract {
    // SAFETY: A page is searched on the main thread.
    unsafe { OnMainThreadByContract::new() }
}

fn document_of(found: &FoundRange) -> CppDocument {
    document_from(found.document(on_main_thread()))
}

fn is_same_document(a: Option<&CppDocument>, b: Option<&CppDocument>) -> bool {
    a.map(CppDocument::as_ptr) == b.map(CppDocument::as_ptr)
}

/// The document of a pointer that C++ answers, null or a live Document.
fn document_or_none(document: *mut c_void) -> Option<CppDocument> {
    // SAFETY: Guaranteed by the caller.
    (!document.is_null()).then(|| unsafe { CppDocument::from_raw(document) })
}

struct Documents<'vm> {
    active: Option<CppDocument>,
    focused: Option<CppDocument>,
    searched: MarkedVec<'vm, CppCell>,
}

impl FindInPage {
    fn this(&self) -> Gc<EmbedderCell<Self>> {
        // SAFETY: Only a cell of the class holds this.
        unsafe {
            Gc::from_non_null(
                NonNull::from(self)
                    .cast::<u8>()
                    .sub(EmbedderCell::<Self>::VALUE_OFFSET)
                    .cast(),
            )
        }
    }

    fn vm(&self) -> &Vm {
        // SAFETY: The page is live for as long as this is.
        unsafe { vm_of_cell(self.page.as_ptr()) }
    }

    fn documents(&self) -> Documents<'_> {
        unsafe extern "C" fn append(documents: *mut c_void, document: NonNull<c_void>) {
            // SAFETY: LibWeb passes the list below on, along with a live document.
            unsafe {
                (*documents.cast::<MarkedVec<'_, CppCell>>()).push(CppCell::from_raw(document.as_ptr()));
            }
        }

        let mut documents = SearchedDocuments {
            active_document: core::ptr::null_mut(),
            focused_document: core::ptr::null_mut(),
        };
        let mut searched = MarkedVec::new(self.vm());
        // SAFETY: The page is live, and the list outlives the call.
        unsafe {
            web_page_documents_to_search(self.page.as_ptr(), &mut documents, (&raw mut searched).cast(), append);
        }
        Documents {
            active: document_or_none(documents.active_document),
            focused: document_or_none(documents.focused_document),
            searched,
        }
    }

    fn animates_dim(&self) -> bool {
        // SAFETY: The page is live.
        unsafe { web_page_animates_find_in_page_dim(self.page.as_ptr()) }
    }

    fn weak_document(slot: &RefCell<Option<WeakCppDocument>>) -> Option<CppDocument> {
        slot.borrow().as_ref().and_then(WeakCppDocument::get)
    }

    fn set_weak_document(&self, slot: &RefCell<Option<WeakCppDocument>>, document: Option<&CppDocument>) {
        let document = document.map(|document| document.downgrade(self.vm()));
        *slot.borrow_mut() = document;
    }

    // Searching.

    fn perform_query(&self, query: &Query, direction: Option<SearchDirection>) -> FindInPageResult {
        let cx = on_main_thread();
        let documents = self.documents();
        let searched = documents.searched.values();

        let active_match = self.active_match();
        // Find carries on from the selection in the document the user is in, which can be a nested one.
        let selected_range = documents
            .focused
            .as_ref()
            .or(documents.active.as_ref())
            .and_then(|document| find_in_page::selected_range(cx, document.cell()));
        let search_start = selected_range.as_ref().or(active_match.as_ref());
        let search_starts_from_active_match = search_start
            .zip(active_match.as_ref())
            .is_some_and(|(search_start, active_match)| search_start.is(active_match));
        let documents_to_search = || {
            searched.iter().map(|document| {
                // SAFETY: The list above keeps the documents alive.
                unsafe { CppDocument::from_raw(document.as_ptr()) }
            })
        };
        for document in documents_to_search() {
            find_in_page::clear_selection(cx, document.cell());
        }

        let mut all_matches = Vec::new();
        let mut should_update_match_index = false;
        let mut active_match_is_still_a_match = false;
        let search_start_document = search_start.map(document_of);
        let has_active_query = self.last_query.borrow().is_some();
        let string = query.string.to_utf16();
        for document in documents_to_search() {
            let mut matches = find_in_page::find_matching_text(cx, document.cell(), &string, query.is_case_sensitive);
            if let Some(search_start) = search_start {
                if is_same_document(search_start_document.as_ref(), Some(&document)) {
                    let from = if direction == Some(SearchDirection::Forward) && !search_starts_from_active_match {
                        SearchFrom::End
                    } else {
                        SearchFrom::Start
                    };
                    // Always return the first match if there is no active query.
                    let new_match_index = if has_active_query {
                        find_in_page::first_match_not_before(cx, &matches, search_start, from)
                    } else {
                        Some(0)
                    };
                    if search_starts_from_active_match {
                        active_match_is_still_a_match = new_match_index
                            .and_then(|index| matches.get(index))
                            .is_some_and(|found| found.has_boundary_points_of(cx, search_start));
                    }
                    should_update_match_index = true;
                    // With no match after the boundary point in this document, the next one is the first match in the
                    // documents that follow it.
                    self.match_index
                        .set(new_match_index.unwrap_or(matches.len()) + all_matches.len());
                }
            } else if is_same_document(documents.active.as_ref(), Some(&document)) {
                self.match_index.set(all_matches.len());
            }

            all_matches.append(&mut matches);
        }

        if let Some(active_document) = &documents.active
            && self.note_searched_url(active_document)
        {
            self.match_index.set(0);
        }

        if let Some(direction) = direction
            && should_update_match_index
        {
            let index = self.match_index.get();
            let last_index = all_matches.len().wrapping_sub(1);
            match direction {
                SearchDirection::Forward if !active_match_is_still_a_match => {}
                SearchDirection::Forward if index >= last_index => self.match_index.set(0),
                SearchDirection::Forward => self.match_index.set(index + 1),
                SearchDirection::Backward if index == 0 => self.match_index.set(last_index),
                SearchDirection::Backward => self.match_index.set(index - 1),
            }
        }

        self.update_active_match(&all_matches);
        self.update_highlighted_matches(if query.highlights_all_matches || query.dims_page {
            &all_matches
        } else {
            &[]
        });
        self.set_dimmed_document(
            documents
                .active
                .as_ref()
                .filter(|_| query.dims_page && !all_matches.is_empty()),
        );
        if let Some(current_match) = self.active_match()
            && Self::weak_document(&self.dimmed_document).is_some()
        {
            let current_match_moved =
                active_match.is_none_or(|active_match| !active_match.has_boundary_points_of(cx, &current_match));
            self.bounce_current_match(current_match_moved);
        }

        FindInPageResult {
            current_match_index: self.match_index.get(),
            total_match_count: all_matches.len(),
            has_total_match_count: true,
        }
    }

    /// Notes that the last query searched `document`, and answers whether the one before searched another page.
    fn note_searched_url(&self, document: &CppDocument) -> bool {
        let url = document.url();
        let url = url.serialize(ExcludeFragment::Yes);
        let mut last_url = self.last_url.borrow_mut();
        if *last_url == url {
            return false;
        }
        url.clone_into(&mut last_url);
        true
    }

    fn find(&self, query: Query) -> FindInPageResult {
        if query.string.is_empty() {
            *self.last_query.borrow_mut() = None;
            self.set_active_match(None);
            self.set_dimmed_document(None);
            self.clear_highlighted_matches_once_dim_has_faded();
            return FindInPageResult::default();
        }

        let result = self.perform_query(&query, None);
        *self.last_query.borrow_mut() = Some(query);
        result
    }

    fn find_again(&self, direction: SearchDirection) -> FindInPageResult {
        let query = self.last_query.borrow().clone();
        query.map_or_else(FindInPageResult::default, |query| {
            self.perform_query(&query, Some(direction))
        })
    }

    fn end(&self) {
        self.set_dimmed_document(None);
        self.clear_highlighted_matches_once_dim_has_faded();
        let active_match = self.active_match();
        self.set_active_match(None);
        if let Some(active_match) = active_match {
            find_in_page::select_former_active_match(on_main_thread(), &active_match);
        }
    }

    // The matches.

    /// https://html.spec.whatwg.org/multipage/interaction.html#fip-active-match
    fn active_match(&self) -> Option<FoundRange> {
        let document = Self::weak_document(&self.active_match_document)?;
        if !document.is_fully_active() {
            self.set_active_match(None);
            return None;
        }
        find_in_page::active_match(on_main_thread(), document.cell())
    }

    fn set_active_match(&self, active_match: Option<&FoundRange>) {
        let document = active_match.map(document_of);
        if let Some(previous_document) = Self::weak_document(&self.active_match_document)
            && !is_same_document(Some(&previous_document), document.as_ref())
        {
            find_in_page::set_active_match(on_main_thread(), previous_document.cell(), None);
        }
        self.set_weak_document(&self.active_match_document, document.as_ref());
        if let Some(document) = document {
            find_in_page::set_active_match(on_main_thread(), document.cell(), active_match);
        }
    }

    fn update_active_match(&self, matches: &[FoundRange]) {
        if self.match_index.get() >= matches.len() && !matches.is_empty() {
            self.match_index.set(0);
        }
        let current_match = matches.get(self.match_index.get());
        self.set_active_match(current_match);
        let Some(current_match) = current_match else {
            return;
        };

        let document = document_of(current_match);
        if document.window().is_none() {
            return;
        }

        // NB: Scroll the matched text itself into view. An element around it can be wider than the viewport, as a <pre>
        //     of long lines is, and then scrolling it into view leaves the match where it is.
        cssom_view::update_layout_for_scroll(on_main_thread(), document.cell(), ScrollLayoutUpdate::ScrollIntoView);
        scroll_a_target_into_view(
            ScrollIntoViewTarget::Range(current_match.range()),
            ScrollBehavior::Instant,
            ScrollIntoViewAlignment::Nearest,
            ScrollIntoViewAlignment::Nearest,
            None,
            None,
            ScrollIntoViewMode::Always,
        );
    }

    /// Highlights `matches`, which are in the order of the documents they are in, and no others.
    fn update_highlighted_matches(&self, matches: &[FoundRange]) {
        let cx = on_main_thread();
        let matches_by_document = || {
            matches
                .chunk_by(|a, b| a.document(cx) == b.document(cx))
                .map(|matches| (document_of(&matches[0]), matches))
        };
        let previous_documents = core::mem::take(&mut *self.highlighted_documents.borrow_mut());
        for previous_document in previous_documents.iter().filter_map(WeakCppDocument::get) {
            if !matches_by_document().any(|(document, _)| is_same_document(Some(&document), Some(&previous_document))) {
                find_in_page::set_highlighted_matches(cx, previous_document.cell(), &[]);
            }
        }
        for (document, matches) in matches_by_document() {
            find_in_page::set_highlighted_matches(cx, document.cell(), matches);
            let document = document.downgrade(self.vm());
            self.highlighted_documents.borrow_mut().push(document);
        }
    }

    fn has_highlighted_matches(&self) -> bool {
        self.highlighted_documents
            .borrow()
            .iter()
            .filter_map(WeakCppDocument::get)
            .any(|document| find_in_page::has_highlighted_matches(on_main_thread(), document.cell()))
    }

    // The dim.

    fn is_dimmed(&self, document: &CppDocument) -> bool {
        is_same_document(Self::weak_document(&self.dimmed_document).as_ref(), Some(document))
    }

    fn is_fading_dim(&self, document: &CppDocument) -> bool {
        self.dim_fade.is_running()
            && is_same_document(Self::weak_document(&self.dim_fade_document).as_ref(), Some(document))
    }

    fn dim_opacity(&self, document: &CppDocument) -> f32 {
        let opacity = if self.is_dimmed(document) { 1.0 } else { 0.0 };
        match self.dim_fade.progress() {
            Some(progress) if self.is_fading_dim(document) => {
                let start_opacity = self.dim_fade_start_opacity.get();
                start_opacity + (opacity - start_opacity) * progress
            }
            _ => opacity,
        }
    }

    fn current_match_scale(&self, document: &CppDocument) -> f32 {
        match self.current_match_bounce.progress() {
            Some(progress) if self.is_dimmed(document) => 1.0 + 0.25 * (1.0 - (2.0 * progress - 1.0).abs()),
            _ => 1.0,
        }
    }

    fn set_dimmed_document(&self, document: Option<&CppDocument>) {
        let previous_document = Self::weak_document(&self.dimmed_document);
        let Some(fading_document) = document.or(previous_document.as_ref()) else {
            return;
        };
        if is_same_document(document, previous_document.as_ref()) {
            return;
        }
        let start_opacity = self.dim_opacity(fading_document);
        self.set_weak_document(&self.dimmed_document, document);

        for (document_to_repaint, is_dimmed) in [(previous_document.as_ref(), false), (document, true)] {
            if let Some(document_to_repaint) = document_to_repaint {
                find_in_page::set_is_dimmed(on_main_thread(), document_to_repaint.cell(), is_dimmed);
                request_repaint(document_to_repaint);
            }
        }

        self.fade_dim(fading_document, start_opacity);
    }

    fn fade_dim(&self, document: &CppDocument, start_opacity: f32) {
        self.clears_highlighted_matches_after_dim_fade.set(false);
        if !self.animates_dim() {
            self.dim_fade.stop();
            return;
        }

        self.set_weak_document(&self.dim_fade_document, Some(document));
        self.dim_fade_start_opacity.set(start_opacity);
        self.dim_fade.start(self.vm(), FadeFindDim { session: self.this() });
    }

    fn clear_highlighted_matches_once_dim_has_faded(&self) {
        if Self::weak_document(&self.dimmed_document).is_some() || !self.dim_fade.is_running() {
            self.update_highlighted_matches(&[]);
            return;
        }
        self.clears_highlighted_matches_after_dim_fade.set(true);
    }

    fn bounce_current_match(&self, current_match_moved: bool) {
        if !self.animates_dim() {
            return;
        }

        let now = MonotonicTime::now();
        let follows_previous_request = self
            .current_match_bounce_request_time
            .replace(Some(now))
            .is_some_and(|request_time| now - request_time < CURRENT_MATCH_BOUNCE_DURATION);

        if !current_match_moved {
            if !self.current_match_bounce.is_running() {
                self.start_current_match_bounce();
            }
            return;
        }

        // A request that closely follows another bounces its match only if no other follows it.
        if !follows_previous_request {
            self.start_current_match_bounce();
            return;
        }

        self.current_match_bounce.stop();
        let timer = self
            .deferred_current_match_bounce_timer
            .borrow_mut(self.vm())
            .get_or_insert_with(|| CppTimer::create_restartable(DelayedBounce { session: self.this() }))
            .clone();
        timer.restart(CURRENT_MATCH_BOUNCE_DURATION);
    }

    fn start_current_match_bounce(&self) {
        let deferred_timer = self.deferred_current_match_bounce_timer.borrow().clone();
        if let Some(deferred_timer) = deferred_timer {
            deferred_timer.stop();
        }
        self.current_match_bounce
            .start(self.vm(), BounceCurrentMatch { session: self.this() });
    }
}

/// The find-in-page session of the page, which this makes if the page has none.
fn ensure_session(page: PageStateRef) -> Gc<EmbedderCell<FindInPage>> {
    if let Some(session) = session_if_any(page) {
        return session;
    }
    let vm = Vm::of_this_thread();
    let session = FIND_IN_PAGE_CLASS.allocate(vm, |_| FindInPage {
        page: page.page.clone(),
        match_index: Cell::new(0),
        last_query: RefCell::new(None),
        last_url: RefCell::new(String::new()),
        active_match_document: RefCell::new(None),
        highlighted_documents: RefCell::new(Vec::new()),
        dimmed_document: RefCell::new(None),
        dim_fade_document: RefCell::new(None),
        dim_fade: Animation::new(DIM_FADE_DURATION),
        dim_fade_start_opacity: Cell::new(0.0),
        clears_highlighted_matches_after_dim_fade: Cell::new(false),
        current_match_bounce: Animation::new(CURRENT_MATCH_BOUNCE_DURATION),
        current_match_bounce_request_time: Cell::new(None),
        deferred_current_match_bounce_timer: GcRefCell::new(None),
    });
    *page.find_in_page.borrow_mut(vm) = Some(session);
    session
}

fn session_if_any(page: PageStateRef) -> Option<Gc<EmbedderCell<FindInPage>>> {
    *page.find_in_page.borrow()
}

/// Searches the page for the query, or ends the search if its string is empty. This process must host the page's
/// traversable.
#[unsafe(no_mangle)]
pub extern "C" fn web_page_find_in_page_find(page: PageStateRef, query: &LentQuery<'_>) -> FindInPageResult {
    ensure_session(page).find(Query {
        string: query.string.to_utf16_string(),
        is_case_sensitive: query.is_case_sensitive,
        highlights_all_matches: query.highlights_all_matches,
        dims_page: query.dims_page,
    })
}

/// Goes on with the last query, or ends the search. This process must host the page's traversable.
#[unsafe(no_mangle)]
pub extern "C" fn web_page_find_in_page_continue(page: PageStateRef, step: FindInPageStep) -> FindInPageResult {
    let Some(session) = session_if_any(page) else {
        return FindInPageResult::default();
    };
    match step {
        FindInPageStep::NextMatch => session.find_again(SearchDirection::Forward),
        FindInPageStep::PreviousMatch => session.find_again(SearchDirection::Backward),
        FindInPageStep::End => {
            session.end();
            FindInPageResult::default()
        }
    }
}

/// Has the search of the page of `document`, if there is one, have no active match.
pub(super) fn clear_active_match(document: &CppDocument) {
    if let Some(session) = session_if_any(PageState::of_document(document)) {
        session.set_active_match(None);
    }
}

/// Tells the page that a document stopped highlighting the last of its matches, which ends the dim of the page once no
/// document highlights any.
pub(super) fn did_drop_highlighted_matches(document: &CppDocument) {
    let page = PageState::of_document(document);
    if session_if_any(page).is_some_and(|session| !session.has_highlighted_matches()) {
        web_page_find_in_page_stop_dimming(page);
    }
}

/// Ends the dim of the page, if it is dimmed, and once it has faded, the highlighting of the matches.
#[unsafe(no_mangle)]
pub extern "C" fn web_page_find_in_page_stop_dimming(page: PageStateRef) {
    if let Some(session) = session_if_any(page)
        && FindInPage::weak_document(&session.dimmed_document).is_some()
    {
        session.set_dimmed_document(None);
        session.clear_highlighted_matches_once_dim_has_faded();
    }
}

/// Has the document, which stops being active, highlight no matches.
pub(crate) fn forget_document(document: &CppDocument) {
    if find_in_page::has_highlighted_matches(on_main_thread(), document.cell()) {
        find_in_page::set_highlighted_matches(on_main_thread(), document.cell(), &[]);
        did_drop_highlighted_matches(document);
    }
}

/// Writes how the document is painted, unless the page was never searched.
#[unsafe(no_mangle)]
pub extern "C" fn web_page_find_in_page_dim(
    page: PageStateRef,
    document: &LentCppCell<cpp_class::Document>,
    dim: &mut FindInPageDim,
) {
    let Some(session) = session_if_any(page) else {
        return;
    };
    let document = CppDocument::from_lent(document);
    *dim = FindInPageDim {
        is_dimmed: session.is_dimmed(&document),
        is_fading: session.is_fading_dim(&document),
        opacity: session.dim_opacity(&document),
        current_match_scale: session.current_match_scale(&document),
    };
}

/// Advance the fade of the dimmed background for find in page, https://html.spec.whatwg.org/multipage/interaction.html#fip-active-match
#[derive(Clone, Copy, Trace)]
struct FadeFindDim {
    session: Gc<EmbedderCell<FindInPage>>,
}

impl WaitingSteps for FadeFindDim {
    fn run(self, _: &Vm) {
        let Self { session } = self;
        session
            .dim_fade
            .advance(FindInPage::weak_document(&session.dim_fade_document));
        if !session.dim_fade.is_running() && session.clears_highlighted_matches_after_dim_fade.replace(false) {
            session.update_highlighted_matches(&[]);
        }
    }
}

/// Start the delayed animation of the active match, https://html.spec.whatwg.org/multipage/interaction.html#fip-active-match
#[derive(Clone, Copy, Trace)]
struct DelayedBounce {
    session: Gc<EmbedderCell<FindInPage>>,
}

impl WaitingSteps for DelayedBounce {
    fn run(self, _: &Vm) {
        let Self { session } = self;
        if FindInPage::weak_document(&session.dimmed_document).is_some() && session.animates_dim() {
            session.start_current_match_bounce();
        }
    }
}

/// Advance the animation of the active match, https://html.spec.whatwg.org/multipage/interaction.html#fip-active-match
#[derive(Clone, Copy, Trace)]
struct BounceCurrentMatch {
    session: Gc<EmbedderCell<FindInPage>>,
}

impl WaitingSteps for BounceCurrentMatch {
    fn run(self, _: &Vm) {
        let Self { session } = self;
        session
            .current_match_bounce
            .advance(FindInPage::weak_document(&session.dimmed_document));
    }
}
