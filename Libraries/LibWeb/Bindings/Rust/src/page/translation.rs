/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Translating the documents of a page: The UI process decides the languages, and translates each unit of text the
//! documents send it. Each document has a translator that splits its text into units and puts the translations back, see
//! translation.rs of libweb_rust.

use core::cell::{Cell, RefCell};
use core::ffi::c_void;

use ak::{Span, Utf16String};
use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, GcRefCell, Trace, Vm};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::translation::{self, Run};

use super::state::{PageState, PageStateRef, run_all};
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class, vm_of_cell};
use crate::bindings::lent_string::LentUtf16String;
use crate::bindings::promise::{OnceSteps, TaskSource, queue_an_element_task};
use crate::bindings::world::on_main_thread;
use crate::dom::document::{CppDocument, WeakCppDocument, document_of};

/// The translator takes one unit at a time, so only a few are sent ahead: The next one to send is picked when one comes
/// back, which is when the page may have scrolled, or changed.
const MAXIMUM_UNITS_IN_FLIGHT: usize = 2;

unsafe extern "C" {
    /// A document that has a translator listens for its mutations.
    fn web_page_did_change_translator_of(document: *mut c_void);
}

struct Languages {
    source: String,
    target: String,
}

#[derive(Default, Trace)]
pub(super) struct Translation {
    /// What the page is translated from and to, while it is translated.
    #[gc(untraced = "it holds no GC cells")]
    languages: RefCell<Option<Languages>>,
    /// Counts the times translating stopped, so that a translation on its way then is dropped as it comes.
    generation: Cell<u64>,
    units_in_flight: Cell<usize>,
    /// For tests: What runs once no document of the page has text waiting to be translated or in flight.
    on_settled: GcRefCell<Vec<OnceSteps>>,
}

#[derive(Trace)]
pub(super) struct PendingUnit {
    page: PageStateRef,
    document: WeakCppDocument,
    unit_id: u64,
    generation: u64,
}

static PENDING_UNIT_CLASS: EmbedderClass<PendingUnit> = EmbedderClass::new("PendingTranslationUnit");

impl EmbedderValue for PendingUnit {
    const CLASS: &'static EmbedderClass<Self> = &PENDING_UNIT_CLASS;
}

pub(super) type LentUnit = EmbedderCell<PendingUnit>;

/// A run of a unit, as it is lent to C++ and back.
#[repr(C)]
pub(super) struct LentRun<'a> {
    text: LentUtf16String<'a>,
    token: u32,
    keep_as_is: bool,
}

impl<'a> LentRun<'a> {
    fn from_run(run: &'a Run) -> Self {
        Self {
            text: LentUtf16String::of(&run.text),
            token: run.token,
            keep_as_is: run.keep_as_is,
        }
    }

    fn to_run(&self) -> Run {
        Run {
            text: self.text.to_utf16_string(),
            token: self.token,
            keep_as_is: self.keep_as_is,
        }
    }
}

impl PageState {
    fn is_translating(&self) -> bool {
        self.translation.languages.borrow().is_some()
    }

    fn start_document_translation(page: PageStateRef, vm: &Vm, document: &CppDocument) {
        let started = {
            let languages = page.translation.languages.borrow();
            let Languages { source, target } = languages.as_ref().expect("the page is translated");
            translation::start(on_main_thread(vm), document.cell(), source, target)
        };
        // SAFETY: The document is live.
        unsafe { web_page_did_change_translator_of(document.as_ptr()) };
        if started {
            Self::translate_next_units(page, vm);
        }
    }

    /// Sends the most urgent units of the documents of the page, as many as may be in flight at once.
    fn translate_next_units(page: PageStateRef, vm: &Vm) {
        let cx = on_main_thread(vm);
        let translation = &page.translation;
        while page.is_translating() && translation.units_in_flight.get() < MAXIMUM_UNITS_IN_FLIGHT {
            let documents = page.hosted_documents(vm);
            let candidate = (0..)
                .map_while(|index| documents.get(index))
                .filter_map(|document| Some((translation::next_candidate(cx, document.cell())?, document)))
                .min_by_key(|((_, priority), _)| *priority);
            let Some(((unit_id, _), document)) = candidate else {
                break;
            };
            let runs = translation::take_unit(cx, document.cell(), unit_id);
            let runs: Vec<_> = runs.iter().map(LentRun::from_run).collect();
            translation.units_in_flight.set(translation.units_in_flight.get() + 1);
            let unit = PENDING_UNIT_CLASS.allocate(vm, |_| PendingUnit {
                page,
                document: document.downgrade(vm),
                unit_id,
                generation: translation.generation.get(),
            });
            // SAFETY: The cell is live.
            let unit = unsafe { CppCell::from_raw(unit.as_ptr().cast()) };
            page.client.request_translation(&runs, &unit);
        }

        let is_settled = |document: &CppDocument| translation::is_settled(cx, document.cell());
        if !translation.on_settled.borrow().is_empty()
            && page.is_translating()
            && translation.units_in_flight.get() == 0
            && page.hosted_documents(vm).values().iter().all(is_settled)
        {
            run_all(vm, &translation.on_settled);
        }
    }

    /// For tests: Translates the page as its translation menu would.
    pub(crate) fn request_translation_for_testing(&self, target_language: &Utf16String) {
        self.client.request_page_translation_for_testing(target_language);
    }

    /// For tests: Runs the steps once no document of the page has text waiting to be translated or in flight.
    pub(crate) fn when_translation_settled(page: PageStateRef, vm: &Vm, steps: OnceSteps) {
        page.translation.on_settled.borrow_mut(vm).push(steps);
        Self::translate_next_units(page, vm);
    }
}

pub(super) unsafe extern "C" fn did_translate(unit: &LentUnit, runs: Option<&Span<'_, LentRun<'_>>>) {
    // SAFETY: The unit is a live cell.
    let vm = unsafe { vm_of_cell(core::ptr::from_ref(unit).cast()) };
    let translation = &unit.page.translation;
    if unit.generation != translation.generation.get() {
        return;
    }
    translation.units_in_flight.set(translation.units_in_flight.get() - 1);
    if let Some(document) = unit.document.get() {
        let runs = runs.map(|runs| runs.as_slice().iter().map(LentRun::to_run).collect());
        translation::did_translate(on_main_thread(vm), document.cell(), unit.unit_id, runs);
    }
    PageState::translate_next_units(unit.page, vm);
}

/// Translates the documents of the page from a language to another, which are UTF-8 strings, unless it is translated.
///
/// # Safety
///
/// The languages must be valid UTF-8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_page_start_translation(page: PageStateRef, source: Span<'_, u8>, target: Span<'_, u8>) {
    let vm = Vm::of_this_thread();
    if page.is_translating() {
        return;
    }
    // SAFETY: Guaranteed by the caller.
    let [source, target] = [source, target].map(|it| unsafe { str::from_utf8_unchecked(it.as_slice()) }.to_owned());
    *page.translation.languages.borrow_mut() = Some(Languages { source, target });
    // NB: A document still loading starts too: The text its parser adds later is translated as the page adds it.
    let documents = page.hosted_documents(vm);
    for document in (0..).map_while(|index| documents.get(index)) {
        PageState::start_document_translation(page, vm, &document);
    }
    PageState::translate_next_units(page, vm);
}

/// The UI process stops the translation as the tab's document changes, and as the user shows the original. So the page
/// forgets it, and the next document isn't translated unless the UI process asks again.
#[unsafe(no_mangle)]
pub extern "C" fn web_page_stop_translation(page: PageStateRef) {
    let vm = Vm::of_this_thread();
    let translation = &page.translation;
    *translation.languages.borrow_mut() = None;
    translation.generation.set(translation.generation.get() + 1);
    translation.units_in_flight.set(0);
    let documents = page.hosted_documents(vm);
    for document in documents.values().iter() {
        translation::forget(on_main_thread(vm), document.cell());
        // SAFETY: The document is live.
        unsafe { web_page_did_change_translator_of(document.as_ptr()) };
    }
}

/// A document that finishes loading in a translated page is translated too, e.g. an iframe's. The tab's own document is
/// translated only as the UI process asks, since the translation applies to the document it was asked for.
#[unsafe(no_mangle)]
pub extern "C" fn web_page_did_completely_load_document(document: &LentCppCell<cpp_class::Document>) {
    let document = CppDocument::from_lent(document);
    let page = PageState::of_document(&document);
    let is_nested = || {
        document
            .navigable()
            .is_some_and(|navigable| !navigable.is_top_level_traversable())
    };
    if page.is_translating() && is_nested() {
        PageState::start_document_translation(page, Vm::of_this_thread(), &document);
    }
}

/// Queues a global task that has the translator of the document of the node scan what the page changed.
#[unsafe(no_mangle)]
pub extern "C" fn web_page_schedule_translation_rescan(node: &NodeCell) {
    let vm = Vm::of_this_thread();
    let document = document_of(vm, node);
    let captures = document.downgrade(vm);
    queue_an_element_task(
        vm,
        &document.node(),
        TaskSource::DOMManipulation,
        captures,
        |vm, document| {
            if let Some(document) = document.get()
                && translation::rescan(on_main_thread(vm), document.cell())
            {
                PageState::translate_next_units(PageState::of_document(&document), vm);
            }
        },
    );
}

/// What tells which language the page is in, as strings whose references pass to C++, or 0 for none.
#[repr(C)]
pub struct LanguageSample {
    declared_language: usize,
    text: usize,
}

/// The UI process asks for the language of the tab's document, which a page hosting it answers.
#[unsafe(no_mangle)]
pub extern "C" fn web_page_translation_language_sample(page: PageStateRef) -> LanguageSample {
    let vm = Vm::of_this_thread();
    let is_top_level = |document: &&CppDocument| {
        let navigable = document.navigable();
        navigable.is_some_and(|navigable| navigable.is_top_level_traversable())
    };
    let (declared_language, text) = page
        .hosted_documents(vm)
        .values()
        .iter()
        .find(is_top_level)
        .map_or((None, None), |document| {
            translation::language_sample(on_main_thread(vm), document.cell())
        });
    let [declared_language, text] = [declared_language, text].map(|it| it.map_or(0, Utf16String::into_raw));
    LanguageSample {
        declared_language,
        text,
    }
}
