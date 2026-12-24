/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a page has asked the user interface for, and what it does with the answers. A cell of this holds the state of a
//! Page, which C++ creates along with the page, and traces.

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, MarkedVec, Trace, Vm};
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_ref::NodeRef;

use super::fullscreen::Fullscreen;
use super::geolocation::GeolocationRequests;
use super::notifications::Notifications;
use super::page_client::CppPageClient;
use super::pickers::Pickers;
use super::text_services::TextServices;
use super::translation::Translation;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::promise::OnceSteps;
use crate::bindings::world::on_main_thread;
use crate::dom::document::CppDocument;
use crate::webdriver::input_commands::WebDriverInput;

unsafe extern "C" {
    fn web_page_state_of_document(document: *mut c_void) -> NonNull<c_void>;
    /// Calls back with the active document of each navigable of the page that this process hosts.
    fn web_page_for_each_hosted_document(
        page: *mut c_void,
        context: *mut c_void,
        append: unsafe extern "C" fn(*mut c_void, NonNull<c_void>),
    );
}

#[derive(Trace)]
pub(crate) struct PageState {
    page: CppCell,
    pub(super) client: CppPageClient,
    pub(super) fullscreen: Fullscreen,
    pub(super) geolocation: GeolocationRequests,
    pub(super) notifications: Notifications,
    pub(super) pickers: Pickers,
    pub(super) text_services: TextServices,
    pub(super) translation: Translation,
    pub(crate) webdriver_input: WebDriverInput,
}

pub(crate) type PageStateRef = Gc<EmbedderCell<PageState>>;

static PAGE_STATE_CLASS: EmbedderClass<PageState> = EmbedderClass::new("PageState");

impl EmbedderValue for PageState {
    const CLASS: &'static EmbedderClass<Self> = &PAGE_STATE_CLASS;
}

pub(super) fn run_all(vm: &Vm, steps: &GcRefCell<Vec<OnceSteps>>) {
    let taken = MarkedVec::new(vm);
    taken.extend_from_slice(&core::mem::take(&mut *steps.borrow_mut(vm)));
    for steps in (0..).map_while(|index| taken.get(index)) {
        steps.run(vm);
    }
}

/// The node document of the node.
pub(crate) fn document_of(vm: &Vm, node: &NodeCell) -> CppDocument {
    document_from(dom_bindings::node_document(on_main_thread(vm), node))
}

/// The document, a node that is one.
pub(super) fn document_from(document: NodeRef) -> CppDocument {
    // SAFETY: The handle keeps the document alive, as the collector scans the stack.
    unsafe { CppDocument::from_raw(core::ptr::from_ref(document.cell()).cast_mut().cast()) }
}

impl PageState {
    pub(crate) fn of_document(document: &CppDocument) -> PageStateRef {
        // SAFETY: The document is live, and its page has its state for as long as it lives.
        unsafe { Gc::from_non_null(web_page_state_of_document(document.as_ptr()).cast()) }
    }

    pub(super) fn page(&self) -> *mut c_void {
        self.page.as_ptr()
    }

    pub(crate) fn hosted_documents<'vm>(&self, vm: &'vm Vm) -> MarkedVec<'vm, CppDocument> {
        unsafe extern "C" fn append(documents: *mut c_void, document: NonNull<c_void>) {
            // SAFETY: LibWeb passes the list below on, along with a live document.
            unsafe {
                (*documents.cast::<MarkedVec<'_, CppDocument>>()).push(CppDocument::from_raw(document.as_ptr()));
            }
        }
        let mut documents = MarkedVec::new(vm);
        // SAFETY: The page is live, and the list outlives the call.
        unsafe { web_page_for_each_hosted_document(self.page.as_ptr(), (&raw mut documents).cast(), append) };
        documents
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn web_page_state_create(
    page: &LentCppCell<cpp_class::Cell>,
    client: &LentCppCell<cpp_class::PageClient>,
) -> NonNull<c_void> {
    PAGE_STATE_CLASS
        .allocate(page.vm(), |_| PageState {
            page: CppCell::from_lent(page),
            client: CppPageClient::from_lent(client),
            fullscreen: Fullscreen::default(),
            geolocation: GeolocationRequests::default(),
            notifications: Notifications::default(),
            pickers: Pickers::default(),
            text_services: TextServices::default(),
            translation: Translation::default(),
            webdriver_input: WebDriverInput::default(),
        })
        .as_non_null()
        .cast()
}
