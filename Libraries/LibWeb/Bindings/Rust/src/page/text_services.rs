/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The services of the UI process for the text that the user edits: it checks the spelling, predicts how the text goes on,
//! and replaces a word that the user finished typing. The documents keep what the answers are for, see
//! editing/document_editing.rs of libweb_rust.

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;
use std::collections::HashSet;

use ak::{Span, Utf16String};
use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, GcRefCell, MarkedVec, Trace, Vm};
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::editing::document_editing::{
    self, EDITING_TASK_SPELL_EXEMPT_WORD_CHECK, EDITING_TASK_SPELL_TYPING_CHECK,
};
use libweb_rust::editing::spelling::{self, SpellingError};
use libweb_rust::editing::text_replacement::{self, TypedWord};
use libweb_rust::editing::writing_suggestions::{self, Suggestion};

use super::state::{PageState, PageStateRef};
use crate::bindings::cpp_cell::{CppCell, LentCppCell, WeakCppCell, cpp_class, vm_of_cell};
use crate::bindings::lent_string::LentUtf16String;
use crate::bindings::promise::{OnceSteps, TaskSource, queue_an_element_task};
use crate::bindings::world::on_main_thread;
use crate::dom::document::{CppDocument, WeakCppDocument};
use crate::internals::internals::PendingAnswer;

unsafe extern "C" {
    /// The EDITING_SERVICE_* flags of the document.
    fn web_page_editing_services(document: *mut c_void) -> u8;
    /// Inserts the text over the selection of the navigable whose active document this is, and answers whether it did.
    fn web_page_insert_replacement_text(document: *mut c_void, text: usize) -> bool;
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TextService {
    SpellChecking,
    WritingSuggestions,
    TextReplacement,
}

#[derive(Default, Trace)]
struct Requests {
    in_flight: Cell<usize>,
    /// For tests: What runs once no document of the page has a request queued or in flight.
    on_settled: GcRefCell<Vec<OnceSteps>>,
}

/// A replacement of a word that the user finished typing, which moved the text after it by `delta`.
struct Shift {
    text: WeakCppCell,
    old_end: usize,
    delta: i64,
    serial: u64,
}

struct Misspelling {
    text: WeakCppCell,
    start: usize,
    end: usize,
    word: Utf16String,
}

#[derive(Default, Trace)]
pub(super) struct TextServices {
    spell_checks: Requests,
    writing_suggestions: Requests,
    text_replacements: Requests,
    /// For tests: What runs when the next writing suggestion request goes to the UI process.
    on_writing_suggestion_requested: GcRefCell<Vec<OnceSteps>>,
    on_spelling_menu_action: GcRefCell<Option<PendingAnswer>>,
    #[gc(untraced = "it holds no GC cells")]
    accepted_spelling_words: RefCell<HashSet<Utf16String>>,
    #[gc(untraced = "it holds weak references only")]
    context_menu_misspelling: RefCell<Option<Misspelling>>,
    /// So an answer can find its word where an earlier replacement moved it.
    #[gc(untraced = "it holds weak references only")]
    shifts: RefCell<Vec<Shift>>,
    last_shift_serial: Cell<u64>,
}

/// What the answer to a request is for.
#[derive(Trace)]
enum Request {
    /// The request of a document with an ID.
    OfDocument(WeakCppDocument, u64),
    ReplaceTypedWord {
        text: WeakCppCell,
        #[gc(untraced = "it holds no GC cells")]
        word: TypedWord,
        last_shift_serial: u64,
    },
    ForTesting(PendingAnswer),
}

#[derive(Trace)]
pub(super) struct PendingRequest {
    page: PageStateRef,
    request: Request,
}

static PENDING_REQUEST_CLASS: EmbedderClass<PendingRequest> = EmbedderClass::new("PendingRequest");

impl EmbedderValue for PendingRequest {
    const CLASS: &'static EmbedderClass<Self> = &PENDING_REQUEST_CLASS;
}

pub(super) type LentRequest = EmbedderCell<PendingRequest>;

/// What the UI process suggests or replaces text with, if it does, as C++ lends it.
#[repr(C)]
pub(super) struct LentSuggestion<'a> {
    start: u32,
    length: u32,
    text: LentUtf16String<'a>,
}

fn run_all(vm: &Vm, steps: &GcRefCell<Vec<OnceSteps>>) {
    let taken = MarkedVec::new(vm);
    taken.extend_from_slice(&core::mem::take(&mut *steps.borrow_mut(vm)));
    for steps in (0..).map_while(|index| taken.get(index)) {
        steps.run(vm);
    }
}

fn node_of(text: &CppCell) -> &NodeCell {
    // SAFETY: The text is a live node.
    unsafe { &*text.as_ptr().cast() }
}

fn document_of(vm: &Vm, node: &NodeCell) -> CppDocument {
    // SAFETY: The node keeps its document alive, and the collector scans the stack.
    unsafe {
        let document = dom_bindings::node_document(on_main_thread(vm), node);
        CppDocument::from_raw(core::ptr::from_ref(document.cell()).cast_mut().cast())
    }
}

/// Runs script.
fn insert_replacement_text(vm: &Vm, text: &NodeCell, replacement: &Utf16String) -> bool {
    // SAFETY: The document and the string are live.
    unsafe { web_page_insert_replacement_text(document_of(vm, text).as_ptr(), replacement.raw_identity()) }
}

pub(crate) fn editing_services(document: &CppDocument) -> u8 {
    // SAFETY: The document is live.
    unsafe { web_page_editing_services(document.as_ptr()) }
}

/// Queues the global tasks the spellchecker and the writing suggestions of the document want, as EDITING_TASK_* flags.
fn queue_editing_tasks(vm: &Vm, document: &CppDocument, tasks: u8) {
    for task in (0..u8::BITS).map(|bit| 1 << bit).filter(|task| tasks & task != 0) {
        let captures = (document.downgrade(vm), Cell::new(task));
        queue_an_element_task(
            vm,
            &document.node(),
            TaskSource::UserInteraction,
            captures,
            |vm, (document, task)| {
                let Some(document) = document.get() else {
                    return;
                };
                let task = task.get();
                let services = editing_services(&document);
                let tasks = document_editing::run_task(on_main_thread(vm), document.cell(), task, services);
                queue_editing_tasks(vm, &document, tasks);
                let service = if task & (EDITING_TASK_SPELL_TYPING_CHECK | EDITING_TASK_SPELL_EXEMPT_WORD_CHECK) != 0 {
                    TextService::SpellChecking
                } else {
                    TextService::WritingSuggestions
                };
                PageState::of_document(&document).run_steps_if_settled(vm, service);
            },
        );
    }
}

impl PageState {
    fn requests(&self, service: TextService) -> &Requests {
        match service {
            TextService::SpellChecking => &self.text_services.spell_checks,
            TextService::WritingSuggestions => &self.text_services.writing_suggestions,
            TextService::TextReplacement => &self.text_services.text_replacements,
        }
    }

    fn is_settled(&self, vm: &Vm, service: TextService) -> bool {
        let cx = on_main_thread(vm);
        let is_settled = |document: &CppDocument| match service {
            TextService::SpellChecking => spelling::spell_checking_is_settled(cx, document.cell()),
            TextService::WritingSuggestions => {
                writing_suggestions::writing_suggestions_are_settled(cx, document.cell())
            }
            TextService::TextReplacement => true,
        };
        self.requests(service).in_flight.get() == 0 && self.hosted_documents(vm).values().iter().all(is_settled)
    }

    fn run_steps_if_settled(&self, vm: &Vm, service: TextService) {
        let on_settled = &self.requests(service).on_settled;
        if !on_settled.borrow().is_empty() && self.is_settled(vm, service) {
            run_all(vm, on_settled);
        }
    }

    /// For tests: Runs the steps once no document of the page has a request of the service queued or in flight.
    pub(crate) fn when_settled(&self, vm: &Vm, service: TextService, steps: OnceSteps) {
        self.requests(service).on_settled.borrow_mut(vm).push(steps);
        self.run_steps_if_settled(vm, service);
    }

    /// For tests: Runs the steps when the next writing suggestion request goes to the UI process.
    pub(crate) fn when_writing_suggestion_requested(&self, vm: &Vm, steps: OnceSteps) {
        let on_requested = &self.text_services.on_writing_suggestion_requested;
        on_requested.borrow_mut(vm).push(steps);
    }

    /// The writing suggestion showing in any document of the page.
    pub(crate) fn showing_writing_suggestion(&self, vm: &Vm) -> Option<Utf16String> {
        let documents = self.hosted_documents(vm);
        let showing = |document: &CppDocument| {
            writing_suggestions::showing_writing_suggestion(on_main_thread(vm), document.cell())
        };
        documents.values().iter().find_map(showing)
    }

    fn begin_request(page: PageStateRef, vm: &Vm, service: TextService, request: Request) -> CppCell {
        let in_flight = &page.requests(service).in_flight;
        in_flight.set(in_flight.get() + 1);
        let request = PENDING_REQUEST_CLASS.allocate(vm, |_| PendingRequest { page, request });
        // SAFETY: The cell is live.
        unsafe { CppCell::from_raw(request.as_ptr().cast()) }
    }

    fn end_request(&self, service: TextService) {
        let in_flight = &self.requests(service).in_flight;
        in_flight.set(in_flight.get() - 1);
    }

    fn check_spelling(page: PageStateRef, vm: &Vm, text: &Utf16String, request: Request) {
        let request = Self::begin_request(page, vm, TextService::SpellChecking, request);
        page.client.request_spell_check(text, &request);
    }

    pub(crate) fn check_spelling_for_testing(page: PageStateRef, vm: &Vm, text: &Utf16String, answer: PendingAnswer) {
        Self::check_spelling(page, vm, text, Request::ForTesting(answer));
    }

    fn suggest_writing(page: PageStateRef, vm: &Vm, text: &Utf16String, caret_offset: u32, request: Request) {
        let request = Self::begin_request(page, vm, TextService::WritingSuggestions, request);
        page.client.request_writing_suggestion(text, caret_offset, &request);
        run_all(vm, &page.text_services.on_writing_suggestion_requested);
    }

    pub(crate) fn suggest_writing_for_testing(
        page: PageStateRef,
        vm: &Vm,
        text: &Utf16String,
        caret_offset: u32,
        answer: PendingAnswer,
    ) {
        Self::suggest_writing(page, vm, text, caret_offset, Request::ForTesting(answer));
    }

    /// How far the replacements since the one with the serial moved the text at the position.
    // NB: Each recorded replacement is in the text as the ones before it left it, so they're applied in order.
    fn shift_since(&self, text: &CppCell, serial: u64, position: usize) -> i64 {
        let position = position as i64;
        let mut moved = position;
        for shift in self.text_services.shifts.borrow().iter() {
            let is_in_text = || {
                shift
                    .text
                    .get()
                    .is_some_and(|shifted| shifted.as_ptr() == text.as_ptr())
            };
            if shift.serial > serial && is_in_text() && shift.old_end as i64 <= moved {
                moved += shift.delta;
            }
        }
        moved - position
    }

    fn replace_typed_word(
        &self,
        vm: &Vm,
        text: &CppCell,
        word: &TypedWord,
        last_shift_serial: u64,
        replacement: &LentSuggestion<'_>,
    ) {
        let sent_length = word.sent_text.length_in_code_units();
        let length = replacement.length as usize;
        if length == 0 || replacement.start as usize + length != sent_length {
            return;
        }
        let node = node_of(text);
        // A replacement of an earlier word can have moved this one.
        let shift = self.shift_since(text, last_shift_serial, word.context_start + sent_length - length);
        let replacement = replacement.text.to_utf16_string();
        let insert = || insert_replacement_text(vm, node, &replacement);
        if let Some(old_end) =
            text_replacement::replace_typed_word(on_main_thread(vm), node, word, length, shift, insert)
        {
            let services = &self.text_services;
            services.last_shift_serial.set(services.last_shift_serial.get() + 1);
            services.shifts.borrow_mut().push(Shift {
                text: WeakCppCell::new(vm, text),
                old_end,
                delta: replacement.length_in_code_units() as i64 - length as i64,
                serial: services.last_shift_serial.get(),
            });
        }
    }

    /// Asks the UI process to activate an item of the spelling menu, a SpellingMenuActionForTesting.
    pub(crate) fn activate_spelling_menu_item(&self, vm: &Vm, action: u8, guess_index: u32, answer: PendingAnswer) {
        *self.text_services.on_spelling_menu_action.borrow_mut(vm) = Some(answer);
        self.client
            .request_spelling_menu_action_for_testing(action, guess_index);
    }

    /// Notes the misspelling that a context menu offers guesses for, from an offset to another of a text node, if any, and
    /// gives its word.
    pub(super) fn set_context_menu_misspelling(
        &self,
        vm: &Vm,
        misspelling: Option<(NonNull<NodeCell>, u32, u32)>,
    ) -> Option<Utf16String> {
        let misspelling = misspelling.and_then(|(text, start, end)| {
            // SAFETY: The text is a live node.
            let text = unsafe { CppCell::from_raw(text.as_ptr().cast()) };
            let (start, end) = (start as usize, end as usize);
            let word = dom_bindings::substring_data(on_main_thread(vm), node_of(&text), start, end - start)?;
            let text = WeakCppCell::new(vm, &text);
            Some(Misspelling { text, start, end, word })
        });
        let word = misspelling.as_ref().map(|misspelling| misspelling.word.clone());
        *self.text_services.context_menu_misspelling.borrow_mut() = misspelling;
        word
    }
}

/// Queues the global tasks the spellchecker and the writing suggestions of the document want, as EDITING_TASK_* flags.
#[unsafe(no_mangle)]
pub extern "C" fn web_page_queue_editing_tasks(document: &LentCppCell<cpp_class::Document>, tasks: u8) {
    queue_editing_tasks(document.vm(), &CppDocument::from_lent(document), tasks);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_page_did_change_selection(document: &LentCppCell<cpp_class::Document>) {
    let document = CppDocument::from_lent(document);
    let vm = Vm::of_this_thread();
    let tasks = document_editing::did_change_document_selection(on_main_thread(vm), document.cell());
    queue_editing_tasks(vm, &document, tasks);
}

/// Tells the spellchecker and the writing suggestions that focus moved to the node, or away. The services are
/// EDITING_SERVICE_* flags.
#[unsafe(no_mangle)]
pub extern "C" fn web_page_did_focus(
    document: &LentCppCell<cpp_class::Document>,
    focused: Option<&NodeCell>,
    services: u8,
) {
    let document = CppDocument::from_lent(document);
    document_editing::did_focus(on_main_thread(Vm::of_this_thread()), document.cell(), focused, services);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_page_did_end_input_method_composition(document: &LentCppCell<cpp_class::Document>) {
    let document = CppDocument::from_lent(document);
    let vm = Vm::of_this_thread();
    let services = editing_services(&document);
    let tasks = document_editing::did_end_input_method_composition(on_main_thread(vm), document.cell(), services);
    queue_editing_tasks(vm, &document, tasks);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_page_request_spell_check(
    document: &LentCppCell<cpp_class::Document>,
    request_id: u64,
    text: LentUtf16String<'_>,
) {
    let document = CppDocument::from_lent(document);
    let vm = Vm::of_this_thread();
    let request = Request::OfDocument(document.downgrade(vm), request_id);
    PageState::check_spelling(PageState::of_document(&document), vm, &text.to_utf16_string(), request);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_page_request_writing_suggestion(
    document: &LentCppCell<cpp_class::Document>,
    request_id: u64,
    text: LentUtf16String<'_>,
    caret_offset: u32,
) {
    let document = CppDocument::from_lent(document);
    let vm = Vm::of_this_thread();
    let request = Request::OfDocument(document.downgrade(vm), request_id);
    let page = PageState::of_document(&document);
    PageState::suggest_writing(page, vm, &text.to_utf16_string(), caret_offset, request);
}

/// Asks for a replacement of the word that typing `typed_code_point` into `typed_into`, the node of the active
/// InputEventsTarget of its document, ended, if it did.
#[unsafe(no_mangle)]
pub extern "C" fn web_page_replace_word_after_typing(typed_into: &NodeCell, typed_code_point: u32) {
    let vm = Vm::of_this_thread();
    let cx = on_main_thread(vm);
    let Some(word) = text_replacement::typed_word(cx, typed_into, typed_code_point) else {
        return;
    };
    let document = document_of(vm, typed_into);
    // SAFETY: The text of the word is a live node.
    let text = unsafe { CppCell::from_raw(word.text.as_ptr().cast()) };
    let page = PageState::of_document(&document);
    let sent_text = word.sent_text.clone();
    let request = Request::ReplaceTypedWord {
        text: WeakCppCell::new(vm, &text),
        word,
        last_shift_serial: page.text_services.last_shift_serial.get(),
    };
    let request = PageState::begin_request(page, vm, TextService::TextReplacement, request);
    page.client.request_text_replacement(&sent_text, &request);
}

pub(super) unsafe extern "C" fn did_check_spelling(pending: &LentRequest, errors: Span<'_, SpellingError>) {
    // SAFETY: The request is a live cell.
    let vm = unsafe { vm_of_cell(core::ptr::from_ref(pending).cast()) };
    let errors = errors.as_slice();
    pending.page.end_request(TextService::SpellChecking);
    match &pending.request {
        Request::OfDocument(document, request_id) => {
            if let Some(document) = document.get() {
                let cx = on_main_thread(vm);
                let tasks = spelling::did_receive_spelling_errors(cx, document.cell(), *request_id, errors);
                queue_editing_tasks(vm, &document, tasks);
            }
        }
        Request::ForTesting(answer) => {
            let ranges = errors
                .iter()
                .map(|error| format!("{}-{}", error.offset, error.offset + error.length));
            let ranges = ranges.collect::<Vec<_>>().join(" ");
            answer.resolve(vm, Utf16String::from_utf8(&ranges));
        }
        Request::ReplaceTypedWord { .. } => unreachable!("a spell check replaces no word"),
    }
    pending.page.run_steps_if_settled(vm, TextService::SpellChecking);
}

pub(super) unsafe extern "C" fn did_suggest_writing(pending: &LentRequest, suggestion: Option<&LentSuggestion<'_>>) {
    // SAFETY: The request is a live cell.
    let vm = unsafe { vm_of_cell(core::ptr::from_ref(pending).cast()) };
    let suggestion = suggestion.map(|suggestion| Suggestion {
        replacement_start: suggestion.start,
        replacement_length: suggestion.length,
        text: suggestion.text.to_utf16_string(),
    });
    pending.page.end_request(TextService::WritingSuggestions);
    match &pending.request {
        Request::OfDocument(document, request_id) => {
            if let Some(document) = document.get() {
                let cx = on_main_thread(vm);
                writing_suggestions::did_receive_writing_suggestion(cx, document.cell(), *request_id, suggestion);
            }
        }
        Request::ForTesting(answer) => {
            let suggestion = suggestion.map_or_else(
                || Utf16String::from_utf8("(none)"),
                |Suggestion {
                     replacement_start,
                     replacement_length,
                     text,
                 }| {
                    let range = Utf16String::from_utf8(&format!("{replacement_start}-{replacement_length}:"));
                    Utf16String::from_units_concatenation([range.as_units(), text.as_units()])
                },
            );
            answer.resolve(vm, suggestion);
        }
        Request::ReplaceTypedWord { .. } => unreachable!("a writing suggestion replaces no word"),
    }
    pending.page.run_steps_if_settled(vm, TextService::WritingSuggestions);
}

pub(super) unsafe extern "C" fn did_find_text_replacement(
    pending: &LentRequest,
    replacement: Option<&LentSuggestion<'_>>,
) {
    // SAFETY: The request is a live cell.
    let vm = unsafe { vm_of_cell(core::ptr::from_ref(pending).cast()) };
    pending.page.end_request(TextService::TextReplacement);
    if let Request::ReplaceTypedWord {
        text,
        word,
        last_shift_serial,
    } = &pending.request
        && let Some(replacement) = replacement
        && let Some(text) = text.get()
    {
        pending
            .page
            .replace_typed_word(vm, &text, word, *last_shift_serial, replacement);
    }
    if pending.page.text_services.text_replacements.in_flight.get() == 0 {
        // No answer is left to find a word that a replacement moved.
        pending.page.text_services.shifts.borrow_mut().clear();
        pending.page.run_steps_if_settled(vm, TextService::TextReplacement);
    }
}

/// Replaces the misspelling that the context menu was opened on with what the user picked.
#[unsafe(no_mangle)]
pub extern "C" fn web_page_replace_context_menu_misspelling(page: PageStateRef, replacement: LentUtf16String<'_>) {
    // A menu takes one action, so the misspelling it was opened on is used up here.
    let Some(misspelling) = page.text_services.context_menu_misspelling.borrow_mut().take() else {
        return;
    };
    let Some(text) = misspelling.text.get() else {
        return;
    };
    // The text may have changed while the menu was open; replace only the word the menu was for.
    let vm = Vm::of_this_thread();
    let Misspelling { start, end, word, .. } = misspelling;
    if text_replacement::select_word(on_main_thread(vm), node_of(&text), start, end, &word) {
        insert_replacement_text(vm, node_of(&text), &replacement.to_utf16_string());
    }
}

/// The user told the spellchecker to ignore or learn a word. Its markers come off, and no answer marks it again, including
/// the answers to checks that ran before the spellchecker knew.
#[unsafe(no_mangle)]
pub extern "C" fn web_page_accept_spelling_word(page: PageStateRef, word: LentUtf16String<'_>) {
    let vm = Vm::of_this_thread();
    let word = word.to_utf16_string();
    for document in page.hosted_documents(vm).values().iter() {
        spelling::remove_spelling_markers_for_word(on_main_thread(vm), document.cell(), &word);
    }
    page.text_services.accepted_spelling_words.borrow_mut().insert(word);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_page_forget_accepted_spelling_words(page: PageStateRef) {
    page.text_services.accepted_spelling_words.borrow_mut().clear();
}

#[unsafe(no_mangle)]
pub extern "C" fn web_page_is_accepted_spelling_word(
    document: &LentCppCell<cpp_class::Document>,
    word: LentUtf16String<'_>,
) -> bool {
    let page = PageState::of_document(&CppDocument::from_lent(document));
    let accepted_words = page.text_services.accepted_spelling_words.borrow();
    accepted_words.contains(&word.to_utf16_string())
}

#[unsafe(no_mangle)]
pub extern "C" fn web_page_did_complete_spelling_menu_action_for_testing(
    page: PageStateRef,
    menu: LentUtf16String<'_>,
) {
    let vm = Vm::of_this_thread();
    let answer = page.text_services.on_spelling_menu_action.borrow_mut(vm).take();
    if let Some(answer) = answer {
        answer.resolve(vm, menu.to_utf16_string());
    }
}
