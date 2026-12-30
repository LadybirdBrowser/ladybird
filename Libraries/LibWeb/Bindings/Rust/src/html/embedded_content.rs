/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The fetches of the resources of the embed and object elements, whose steps libweb_rust runs, see
//! Rust/src/html/embed.rs and Rust/src/html/object.rs.

use core::ffi::c_void;
use core::ptr::NonNull;

use libfetch_rust::infrastructure::http::request::{CredentialsMode, Destination, InitiatorType, Mode};
use libjs_rust::api::{Gc, Realm, Trace, Value, Vm};
use liburl_rust::Url;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_class::NodeClassId;
use libweb_rust::html::embed::{self, EmbedResponse};
use libweb_rust::html::navigable_container::{EmbeddedContentHooks, embedded_content_fetch_stopped};
use libweb_rust::html::object;
use libwebcommon_rust::fetch::mime::extract_mime_type;

use crate::bindings::cpp_cell::{CppCell, WeakCppCell};
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::on_main_thread;
use crate::dom::document::document_of;
use crate::fetch::body::{ProcessBody, ProcessBodyIncrementally, fully_read, incrementally_read};
use crate::fetch::fetching::{
    BodyIntent, FetchAlgorithms, ProcessResponse, ProcessResponseSteps, UseParallelQueue, fetch,
};
use crate::fetch::infrastructure::fetch_controller::CppFetchController;
use crate::fetch::infrastructure::http::requests::{InfrastructureRequest, materialize};
use crate::fetch::infrastructure::http::response_view::{CppResponseView, ResponseFields};
use crate::fetch::response::is_ok_status;
use crate::html::fetch_client::FetchClient;

pub(crate) const HOOKS: EmbeddedContentHooks = EmbeddedContentHooks {
    fetch: fetch_embedded_content,
    abort_fetch,
};

fn fetch_embedded_content(element: &NodeCell, url: &Url, fetch_id: u64) -> NonNull<c_void> {
    let vm = Vm::of_this_thread();
    let settings_object = document_of(vm, element).relevant_settings_object();
    let element = DomNode::from(element);
    let (destination, initiator_type) = match element.class_id() {
        NodeClassId::HTMLEmbedElement => (Destination::Embed, InitiatorType::Embed),
        NodeClassId::HTMLObjectElement => (Destination::Object, InitiatorType::Object),
        class => unreachable!("{class:?} fetches no embedded content"),
    };

    // https://html.spec.whatwg.org/multipage/iframe-embed-object.html#the-embed-element-setup-steps
    // 3. Let request be a new request whose URL is url, client is element's node document's relevant settings object,
    //    destination is "embed", credentials mode is "include", mode is "navigate", initiator type is "embed", and
    //    whose use-URL-credentials flag is set.
    // https://html.spec.whatwg.org/multipage/iframe-embed-object.html#the-object-element:queue-an-element-task
    // 4. Let request be a new request whose URL is url, client is the element's node document's relevant settings
    //    object, destination is "object", credentials mode is "include", mode is "navigate", initiator type is
    //    "object", and whose use-URL-credentials flag is set.
    let mut request = InfrastructureRequest::new(url.clone());
    request.client = Some(FetchClient::SettingsObject(settings_object.clone()));
    request.destination = Some(destination);
    request.credentials_mode = CredentialsMode::Include;
    request.mode = Mode::Navigate;
    request.initiator_type = Some(initiator_type);
    request.use_url_credentials = true;

    let algorithms = FetchAlgorithms {
        body_intent: BodyIntent::DeliverStreamToConsumerAgent,
        process_response: Some(ProcessResponseSteps::new(
            vm,
            ProcessContentResponse { element, fetch_id },
        )),
        process_response_consume_body: None,
    };
    let controller = fetch(
        &settings_object,
        &materialize(&request),
        &algorithms,
        UseParallelQueue::No,
    );
    let weak_element = WeakCppCell::new(vm, &CppCell::of_node(element.cell()));
    controller.set_stop_steps(vm, (weak_element, fetch_id), |vm, (element, fetch_id)| {
        // SAFETY: A cell that the weak reference still has is the live element.
        let element = element
            .get()
            .and_then(|element| unsafe { DomNode::from_ptr(element.as_ptr()) });
        if let Some(element) = element {
            embedded_content_fetch_stopped(on_main_thread(vm), element.cell(), fetch_id);
        }
    });
    NonNull::new(controller.as_ptr()).expect("a fetch controller is a cell")
}

/// # Safety
///
/// `fetch_controller` must be a live cell that fetch_embedded_content() answered.
unsafe fn abort_fetch(element: &NodeCell, fetch_controller: NonNull<c_void>) {
    let realm = realm_of(Vm::of_this_thread(), element);
    // SAFETY: Guaranteed by the caller.
    unsafe { CppFetchController::from_raw(fetch_controller.as_ptr()) }.abort(realm);
}

fn realm_of(vm: &Vm, element: &NodeCell) -> Gc<Realm> {
    document_of(vm, element).relevant_settings_object().realm()
}

/// What processes the response to the fetch of the content of an element.
#[derive(Trace)]
struct ProcessContentResponse {
    element: DomNode,
    fetch_id: u64,
}

impl ProcessResponse for ProcessContentResponse {
    fn process_response(&self, vm: &Vm, response: &CppResponseView) {
        if self.element.class_id() == NodeClassId::HTMLObjectElement {
            return process_object_response(vm, self.element, self.fetch_id, response);
        }
        let fields = response.describe_without_body();
        let embed_response = EmbedResponse {
            response: NonNull::new(response.as_ptr()).expect("a response is a cell"),
            is_network_error: fields.is_network_error(),
            has_body: response.body().is_some(),
            url: fields.url().cloned(),
            content_type: extract_mime_type(&*fields.header_list.borrow()),
        };
        // SAFETY: The response is live.
        unsafe {
            embed::process_response(on_main_thread(vm), self.element.cell(), self.fetch_id, &embed_response);
        }
    }
}

fn process_object_response(vm: &Vm, object: DomNode, fetch_id: u64, response: &CppResponseView) {
    let realm = realm_of(vm, object.cell());
    let fields = response.describe_without_body();
    if fields.is_network_error() {
        return object::resource_did_fail(on_main_thread(vm), object.cell(), fetch_id);
    }

    if !is_ok_status(fields.status) {
        // NB: Fetch only reports the response's timing once its body has been fully read, so read it without holding
        //     back the failure.
        if let Some(body) = response.body() {
            incrementally_read(vm, &body, IgnoreBody, realm);
        }
        return object::resource_did_fail(on_main_thread(vm), object.cell(), fetch_id);
    }

    let response = if fields.is_cors_cross_origin() {
        response.unsafe_response()
    } else {
        response.clone()
    };
    let steps = ProcessObjectBody {
        object,
        fetch_id,
        response: response.describe_without_body(),
    };
    // NB: A response without a body, such as a 204, has nothing to read: Its data is empty.
    let Some(body) = response.body() else {
        return steps.process_body(vm, Vec::new());
    };
    fully_read(vm, realm, &body, steps, realm);
}

/// What processes the body of the response to the fetch of an object element.
#[derive(Trace)]
struct ProcessObjectBody {
    object: DomNode,
    fetch_id: u64,
    #[gc(untraced)]
    response: ResponseFields,
}

impl ProcessBody for ProcessObjectBody {
    fn process_body(&self, vm: &Vm, data: Vec<u8>) {
        let content_type = extract_mime_type(&*self.response.header_list.borrow());
        object::resource_did_load(
            on_main_thread(vm),
            self.object.cell(),
            self.fetch_id,
            self.response.url(),
            content_type,
            &data,
        );
    }

    fn process_body_error(&self, vm: &Vm, _: Value) {
        object::resource_did_fail(on_main_thread(vm), self.object.cell(), self.fetch_id);
    }
}

/// Reads a body to its end for nothing.
#[derive(Trace)]
struct IgnoreBody;

impl ProcessBodyIncrementally for IgnoreBody {
    fn process_body_chunk(&self, _: &Vm, _: &[u8]) {}
    fn process_end_of_body(&self, _: &Vm) {}
    fn process_body_error(&self, _: &Vm) {}
}
