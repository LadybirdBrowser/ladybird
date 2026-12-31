/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The documents that use elements refer to, see Rust/src/svg/use_element.rs.

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;
use libweb_rust::dom::bindings::ScriptHook;
use std::collections::{HashMap, VecDeque};

use libfetch_rust::infrastructure::http::request::Mode;
use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, GcWeak, Realm, Trace, Value, Vm};
use liburl_rust::Url;
use liburl_rust::url::ExcludeFragment;
use libweb_rust::dom::bindings::{ResourceDocumentHooks, resource_document_done};
use libweb_rust::dom::document_loading::build_xml_document;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_class::NodeClassId;
use libweb_rust::dom::node_core::DocumentCell;

use crate::bindings::dom_node::DomNode;
use crate::bindings::world::on_main_thread;
use crate::dom::document::{CppDocument, document_of};
use crate::fetch::body::{ProcessBody, fully_read, read_and_discard};
use crate::fetch::fetching::{
    BodyIntent, FetchAlgorithms, ProcessResponse, ProcessResponseSteps, UseParallelQueue, fetch, has_resource_loader,
};
use crate::fetch::infrastructure::fetch_controller::CppFetchController;
use crate::fetch::infrastructure::http::requests::{Destination, materialize};
use crate::fetch::infrastructure::http::response_view::CppResponseView;
use crate::fetch::response::is_ok_status;
use crate::html::cors_setting_attribute::CORSSettingAttribute;
use crate::html::fetch_client::FetchClient;
use crate::html::fetching::create_a_potential_cors_request;

pub(crate) const HOOKS: ResourceDocumentHooks = ResourceDocumentHooks {
    fetch: ScriptHook::new(fetch_for_use_element),
    stop_waiting,
};

/// The resource documents of a document, by URL. The resource documents themselves share them, so every URL loads once
/// per page, and documents that refer to each other find each other there rather than loading each other anew.
#[derive(Trace)]
struct ResourceDocuments {
    owner: CppDocument,
    // NB: The page picks the URLs, and the hasher is seeded.
    by_url: GcRefCell<HashMap<String, ResourceDocumentRef>>,
}

static RESOURCE_DOCUMENTS_CLASS: EmbedderClass<ResourceDocuments> = EmbedderClass::new("SVGResourceDocuments");

impl EmbedderValue for ResourceDocuments {
    const CLASS: &'static EmbedderClass<Self> = &RESOURCE_DOCUMENTS_CLASS;
}

fn resource_documents_of(vm: &Vm, document: &CppDocument) -> Gc<EmbedderCell<ResourceDocuments>> {
    // SAFETY: The cell is of the class.
    unsafe { document.embedder_cell(DocumentCell::SvgResourceDocuments) }.unwrap_or_else(|| {
        let documents = RESOURCE_DOCUMENTS_CLASS.allocate(vm, |_| ResourceDocuments {
            owner: document.clone(),
            by_url: GcRefCell::new(HashMap::new()),
        });
        // SAFETY: The cell is of the class.
        unsafe { document.set_embedder_cell(DocumentCell::SvgResourceDocuments, documents) };
        documents
    })
}

/// A document that use elements refer to, which is fetched once for all of them.
/// https://svgwg.org/svg2-draft/linking.html#processingURL-fetch
// NB: The document is parsed as an XML document. Its content type is not checked, since servers often serve SVG files
//     with a wrong one, and any well-formed XML document will do, whatever its root element, since a use element only
//     looks up an element in it by its ID.
#[derive(Trace)]
struct ResourceDocument {
    documents: Gc<EmbedderCell<ResourceDocuments>>,
    #[gc(untraced)]
    url: Url,
    is_done: Cell<bool>,
    /// The parsed document, unless the fetch or the parser failed or has not finished yet.
    document: GcRefCell<Option<CppDocument>>,
    fetch_controller: GcRefCell<Option<CppFetchController>>,
    /// The use elements that wait for the end of the fetch.
    waiting: GcRefCell<VecDeque<DomNode>>,
}

static RESOURCE_DOCUMENT_CLASS: EmbedderClass<ResourceDocument> = EmbedderClass::new("SVGResourceDocument");

impl EmbedderValue for ResourceDocument {
    const CLASS: &'static EmbedderClass<Self> = &RESOURCE_DOCUMENT_CLASS;
}

type ResourceDocumentRef = Gc<EmbedderCell<ResourceDocument>>;

fn fetch_for_use_element(use_element: &NodeCell, url: &Url) -> Option<NonNull<c_void>> {
    let vm = Vm::of_this_thread();
    let documents = resource_documents_of(vm, &document_of(vm, use_element));
    let key = url.serialize(ExcludeFragment::No);
    let known = documents.by_url.borrow().get(key).copied();
    let resource_document = known.unwrap_or_else(|| {
        let resource_document = RESOURCE_DOCUMENT_CLASS.allocate(vm, |_| ResourceDocument {
            documents,
            url: url.clone(),
            is_done: Cell::new(false),
            document: GcRefCell::new(None),
            fetch_controller: GcRefCell::new(None),
            waiting: GcRefCell::new(VecDeque::new()),
        });
        documents
            .by_url
            .borrow_mut(vm)
            .insert(key.to_owned(), resource_document);
        resource_document
    });

    let use_element = DomNode::from(use_element);
    if resource_document.is_done.get() {
        resource_document.tell(vm, use_element);
        return None;
    }
    resource_document.waiting.borrow_mut(vm).push_back(use_element);
    if known.is_none() {
        ResourceDocument::fetch(resource_document, vm);
    }
    (!resource_document.is_done.get()).then(|| resource_document.as_non_null().cast())
}

/// # Safety
///
/// `resource_document` must be a live cell that fetch_for_use_element() answered.
unsafe fn stop_waiting(resource_document: NonNull<c_void>, use_element: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let resource_document: ResourceDocumentRef = unsafe { Gc::from_non_null(resource_document.cast()) };
    let use_element = DomNode::from(use_element);
    let mut waiting = resource_document.waiting.borrow_mut(Vm::of_this_thread());
    if let Some(index) = waiting.iter().position(|waiting| *waiting == use_element) {
        waiting.remove(index);
    }
}

impl ResourceDocument {
    fn fetch(this: ResourceDocumentRef, vm: &Vm) {
        if !has_resource_loader() {
            return this.finish(vm, None);
        }

        // For all other references, the "no-cors" state.
        let mut request =
            create_a_potential_cors_request(&this.url, Some(Destination::Image), CORSSettingAttribute::NoCORS);
        // AD-HOC: Set the mode that the same-origin fallback flag gives, as HTML does for track elements, so that Fetch
        //         enforces the ‘use’ origin restriction before sending a request and across redirects.
        request.mode = Mode::SameOrigin;
        let settings_object = this.documents.owner.relevant_settings_object();
        request.client = Some(FetchClient::SettingsObject(settings_object.clone()));

        let weak_this = GcWeak::new(vm.heap(), this);
        let steps = ProcessDocumentResponse(weak_this.clone());
        let algorithms = FetchAlgorithms {
            process_response: Some(ProcessResponseSteps::new(vm, steps)),
            ..FetchAlgorithms::new(BodyIntent::DeliverStreamToConsumerAgent)
        };
        let controller = fetch(
            &settings_object,
            &materialize(&request),
            &algorithms,
            UseParallelQueue::No,
        );
        controller.set_stop_steps(vm, weak_this, |vm, resource_document| {
            if let Some(resource_document) = resource_document.get() {
                Self::did_stop(resource_document, vm);
            }
        });
        // NB: A fetch that ended before fetch() returned keeps no controller.
        if !this.is_done.get() {
            *this.fetch_controller.borrow_mut(vm) = Some(controller);
        }
    }

    fn realm(&self) -> Gc<Realm> {
        self.documents.owner.relevant_settings_object().realm()
    }

    fn tell(&self, vm: &Vm, use_element: DomNode) {
        let document = self.document.borrow().clone();
        resource_document_done(
            on_main_thread(vm),
            use_element.cell(),
            document.as_ref().map(CppDocument::cell),
        );
    }

    fn finish(&self, vm: &Vm, document: Option<CppDocument>) {
        if self.is_done.replace(true) {
            return;
        }
        *self.document.borrow_mut(vm) = document;
        self.fetch_controller.borrow_mut(vm).take();
        // NB: The steps of a use element can have those after it no longer wait.
        loop {
            let use_element = self.waiting.borrow_mut(vm).pop_front();
            let Some(use_element) = use_element else {
                break;
            };
            self.tell(vm, use_element);
        }
    }

    // NB: A stopped fetch never responds, so the use elements that wait for it end without a document, and a later
    //     reference to the URL fetches it again.
    fn did_stop(this: ResourceDocumentRef, vm: &Vm) {
        if this.is_done.get() {
            return;
        }
        this.documents
            .by_url
            .borrow_mut(vm)
            .remove(this.url.serialize(ExcludeFragment::No));
        this.finish(vm, None);
    }

    fn parse(&self, vm: &Vm, url: Url, data: &[u8]) {
        // NB: The document is parsed with scripting disabled, like an image's, and only lends elements to the shadow
        //     trees of use elements, so it needs no browsing context of its own.
        let owner = &self.documents.owner;
        let document = CppDocument::create(owner, NodeClassId::Document, &url);
        document.set_content_type("image/svg+xml");
        document.set_origin(owner.origin());
        // SAFETY: The cell is of the class.
        unsafe { document.set_embedder_cell(DocumentCell::SvgResourceDocuments, self.documents) };

        if build_xml_document(on_main_thread(vm), document.cell(), data, None, false) {
            self.finish(vm, Some(document));
        } else {
            ak::dbgln!(
                "SVGResourceDocument: Failed to parse {}",
                url.serialize(ExcludeFragment::No)
            );
            self.finish(vm, None);
        }
    }
}

/// What processes the response of the fetch of a resource document.
#[derive(Trace)]
struct ProcessDocumentResponse(GcWeak<EmbedderCell<ResourceDocument>>);

impl ProcessResponse for ProcessDocumentResponse {
    fn process_response(&self, vm: &Vm, response: &CppResponseView) {
        let Some(resource_document) = self.0.get() else {
            return;
        };
        let Some(body) = response.body() else {
            return resource_document.finish(vm, None);
        };
        let realm = resource_document.realm();
        let fields = response.describe_without_body();
        if !is_ok_status(fields.status) {
            // NB: The body of an error response still has to be read, or its transport stays paused until the network
            //     gives up on it.
            read_and_discard(vm, &body, realm);
            return resource_document.finish(vm, None);
        }
        let steps = ProcessDocumentBody {
            resource_document: self.0.clone(),
            url: fields.url().unwrap_or(&resource_document.url).clone(),
        };
        fully_read(vm, realm, &body, steps, realm);
    }
}

/// What processes the body of that response.
#[derive(Trace)]
struct ProcessDocumentBody {
    resource_document: GcWeak<EmbedderCell<ResourceDocument>>,
    #[gc(untraced)]
    url: Url,
}

impl ProcessBody for ProcessDocumentBody {
    fn process_body(&self, vm: &Vm, data: Vec<u8>) {
        if let Some(resource_document) = self.resource_document.get() {
            resource_document.parse(vm, self.url.clone(), &data);
        }
    }

    fn process_body_error(&self, vm: &Vm, _: Value) {
        if let Some(resource_document) = self.resource_document.get() {
            resource_document.finish(vm, None);
        }
    }
}
