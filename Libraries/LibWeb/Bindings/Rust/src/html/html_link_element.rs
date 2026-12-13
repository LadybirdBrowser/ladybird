/*
 * Copyright (c) 2018-2025, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, the SerenityOS developers.
 * Copyright (c) 2021, Sam Atkins <atkinssj@serenityos.org>
 * Copyright (c) 2023, Srikavin Ramkumar <me@srikavin.me>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLLinkElement that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/semantics.html#htmllinkelement, and fetching the resources of links,
//! https://html.spec.whatwg.org/multipage/semantics.html#fetching-and-processing-a-resource-from-a-link-element

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::{Utf16FlyString, Utf16String};
use libhttp_rust::header::get_decode_and_split_link_header_value;
use libhttp_rust::link_header::{Link, parse_link_field_value};
use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, Trace, Vm};
use liburl_rust::url::ExcludeFragment;
use liburl_rust::{RustUrl, Url};
use libweb_rust::NativeMediaList;
use libweb_rust::dom::bindings::TokenListAttribute;
use libweb_rust::html::image::referrer_policy_attribute_state;
use libweb_rust::html::link::{
    LINK_TYPE_ICON, LINK_TYPE_STYLESHEET, current_fetch_generation, link_types_of, module_preload_destination,
    type_matches_destination,
};
use libweb_rust::html::source_set::{SourceSet, create_a_source_set_for_document, source_set_of_link_element};

use crate::bindings::WebIdlResult;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, WeakCppCell, cpp_class};
use crate::bindings::dom_node::DomNode;
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::event_target::{CppEvent, CppEventTarget};
use crate::bindings::global_object::window_from_global_object;
use crate::bindings::interface::Ref;
use crate::bindings::world::{BrandedCallContext, on_main_thread};
use crate::css::media_query_list::matches_the_environment;
use crate::dom::document::CppDocument;
use crate::dom::dom_token_list::{DOMTokenList, reflected_token_list};
use crate::dom::element::CppElement;
use crate::domurl::url::parse_url;
use crate::fetch::infrastructure::fetch_controller::CppFetchController;
use crate::fetch::infrastructure::http::header_list::CppHeaderList;
use crate::fetch::infrastructure::http::requests::{
    CppRequest, Destination, Initiator, InitiatorType, ParserMetadata, request_priority_from_string,
};
use crate::fetch::infrastructure::http::response_view::CppResponseView;
use crate::fetch::infrastructure::http::responses::{BodyBytes, CppResponse, ImmutableBytes};
use crate::fetch::request::{ReferrerPolicy, RequestPriority};
use crate::fetch::response::is_ok_status;
use crate::html::cors_setting_attribute::{
    CORSSettingAttribute, cors_setting_attribute_from_keyword, cors_settings_attribute_credentials_mode,
};
use crate::html::fetch_client::FetchClient;
use crate::html::fetching::{
    OnFetchScriptComplete, create_a_potential_cors_request, fetch_a_modulepreload_module_script_graph,
    resolve_a_module_integrity_metadata,
};
use crate::html::html_or_svg_or_math_ml_element::nonce_of_element;
use crate::html::policy_container::CppPolicyContainer;
use crate::html::preload_entry::{
    CppPreloadEntry, CppPreloadKey, set_preloaded_resource, translate_a_preload_destination,
};
use crate::html::script_fetch_options::ScriptFetchOptions;
use crate::html::window::device_pixel_ratio_of;

unsafe extern "C" {
    /// Returns the fetch controller. The cell is a ProcessResponseConsumeBody.
    fn web_html_link_element_fetch(
        settings_object: *mut c_void,
        request: *mut c_void,
        process_response_consume_body: *mut c_void,
    ) -> *mut c_void;

    /// Sets the controller of the fetch that the link element stops when it fetches again, which can be null.
    fn web_html_link_element_set_fetch_controller(link: *mut c_void, controller: *mut c_void);

    /// https://html.spec.whatwg.org/multipage/links.html#link-type-stylesheet:linked-resource-fetch-setup-steps
    fn web_html_link_element_stylesheet_linked_resource_fetch_setup_steps(
        link: *mut c_void,
        request: *mut c_void,
    ) -> bool;

    /// Removes the style sheet associated with the link element, if any.
    fn web_html_link_element_remove_associated_css_style_sheet(link: *mut c_void);

    /// Stops blocking scripts, rendering and the load event on the style sheet of the link element.
    fn web_html_link_element_stop_blocking_on_style_sheet(link: *mut c_void);

    /// The body bytes are null if success is false.
    /// https://html.spec.whatwg.org/multipage/semantics.html#process-the-linked-resource
    fn web_html_link_element_process_linked_resource(
        link: *mut c_void,
        success: bool,
        request_url: *const RustUrl,
        response: *mut c_void,
        origin_clean: bool,
        body_bytes: *const ImmutableBytes,
    );

    /// Resolves the host of the URL, if there is a ResourceLoader.
    fn web_loader_prefetch_dns(document: *mut c_void, url: *const RustUrl, source_url: *const RustUrl);

    /// Connects to the host of the URL, if there is a ResourceLoader. The document can be null.
    fn web_loader_preconnect(document: *mut c_void, url: *const RustUrl, source_url: *const RustUrl);
}

/// https://html.spec.whatwg.org/multipage/semantics.html#link-processing-options
// FIXME: Add the initiator, origin and on document ready items, which nothing uses yet.
struct LinkProcessingOptions {
    // href (default the empty string)
    href: Utf16String,

    // integrity (default the empty string)
    integrity: Utf16String,

    // type (default the empty string)
    r#type: Utf16String,

    // cryptographic nonce metadata (default the empty string)
    //     A string
    cryptographic_nonce_metadata: Utf16String,

    // destination (default the empty string)
    //     A destination type.
    destination: Option<Destination>,

    // crossorigin (default No CORS)
    //     A CORS settings attribute state
    crossorigin: CORSSettingAttribute,

    // referrer policy (default the empty string)
    //     A referrer policy
    referrer_policy: ReferrerPolicy,

    // source set (default null)
    //     Null or a source set
    source_set: Option<SourceSet>,

    // base URL
    //     A URL
    base_url: Url,

    // environment
    //     An environment
    environment: CppEnvironmentSettingsObject,

    // policy container
    //     A policy container
    policy_container: CppPolicyContainer,

    // document (default null)
    //     Null or a Document
    document: Option<CppDocument>,

    // fetch priority (default Auto)
    //     A fetch priority attribute state
    fetch_priority: RequestPriority,
}

/// https://html.spec.whatwg.org/multipage/images.html#select-an-image-source-from-a-source-set
fn device_pixel_ratio(environment: &CppEnvironmentSettingsObject) -> f64 {
    // 5. Let devicePixelRatio be 1.0.
    let mut device_pixel_ratio = 1.0;

    // 6. If document is fully active, then set devicePixelRatio to the result of determining the device pixel ratio for
    //    document.
    if let Some(window) = window_from_global_object(environment.global_object())
        && window.associated_document().is_fully_active()
    {
        device_pixel_ratio = device_pixel_ratio_of(&window);
    }
    device_pixel_ratio
}

fn fire_an_event(element: &CppElement, name: &str) {
    let realm = element.relevant_settings_object().realm();
    // SAFETY: The element is live, and is an EventTarget whose cell starts where the element's does, as EventTarget is
    //         its primary base class.
    let event_target = unsafe { CppEventTarget::from_raw(element.as_ptr()) };
    event_target.dispatch_event(&CppEvent::create(realm, name, false, false, false));
}

fn fetch_generation_of(el: &CppElement) -> u64 {
    current_fetch_generation(el.on_main_thread(), el.cell())
}

fn set_fetch_controller(el: &CppElement, controller: Option<&CppFetchController>) {
    let controller = controller.map_or(core::ptr::null_mut(), CppFetchController::as_ptr);
    // SAFETY: The element and the controller are live.
    unsafe { web_html_link_element_set_fetch_controller(el.as_ptr(), controller) };
}

/// A fetch of a link element, which does not keep the element alive.
#[derive(Clone, Trace)]
pub(crate) struct LinkFetch {
    element: WeakCppCell,
    #[gc(untraced)]
    fetch_generation: u64,
}

impl LinkFetch {
    fn current(vm: &Vm, el: &CppElement) -> Self {
        Self {
            element: WeakCppCell::new(vm, el.as_cell()),
            fetch_generation: fetch_generation_of(el),
        }
    }

    /// The link element, unless it is gone or has fetched again since.
    fn element(&self) -> Option<CppElement> {
        // SAFETY: The cell is a live link element.
        let el = unsafe { CppElement::from_raw(self.element.get()?.as_ptr()) };
        (fetch_generation_of(&el) == self.fetch_generation).then_some(el)
    }

    /// Step 6 of
    /// https://html.spec.whatwg.org/multipage/links.html#link-type-preload:fetch-and-process-the-linked-resource-2
    fn preload_complete(&self, response: &CppResponse) {
        let Some(el) = self.element() else {
            return;
        };

        // 1. If response is a network error, fire an event named error at el. Otherwise, fire an event named load at el.
        if response.is_network_error() {
            fire_an_event(&el, "error");
        } else {
            fire_an_event(&el, "load");
        }
    }

    /// Step 14 of
    /// https://html.spec.whatwg.org/multipage/links.html#link-type-modulepreload:fetch-and-process-the-linked-resource
    pub(crate) fn modulepreload_complete(&self, result: Option<&CppCell>) {
        let Some(el) = self.element() else {
            return;
        };

        // 1. If result is null, then fire an event named error at el, and return.
        if result.is_none() {
            fire_an_event(&el, "error");
            return;
        }

        // 2. Fire an event named load at el.
        fire_an_event(&el, "load");
    }
}

#[derive(Trace)]
enum ProcessResponseConsumeBody {
    Default(DefaultFetch),
    Preload(PreloadFetch),
    Prefetch(PrefetchFetch),
}

static PROCESS_RESPONSE_CONSUME_BODY_CLASS: EmbedderClass<ProcessResponseConsumeBody> =
    EmbedderClass::new("HTMLLinkProcessResponseConsumeBody");

impl EmbedderValue for ProcessResponseConsumeBody {
    const CLASS: &'static EmbedderClass<Self> = &PROCESS_RESPONSE_CONSUME_BODY_CLASS;
}

/// The body bytes are null where the body is null or, with `is_failure`, where reading it failed.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_link_element_process_response_consume_body(
    process_response_consume_body: NonNull<c_void>,
    response: &LentCppCell<cpp_class::ResponseView>,
    is_failure: bool,
    body_bytes: Option<&ImmutableBytes>,
) {
    let response = CppResponseView::from_lent(response);
    let body_bytes = match body_bytes {
        Some(body_bytes) => BodyBytes::ByteSequence(body_bytes),
        None if is_failure => BodyBytes::Failure,
        None => BodyBytes::Null,
    };
    // SAFETY: LibWeb passes the cell that fetch() gave it, which the fetch keeps alive.
    let steps =
        unsafe { Gc::from_non_null(process_response_consume_body.cast::<EmbedderCell<ProcessResponseConsumeBody>>()) };
    match &**steps {
        ProcessResponseConsumeBody::Default(fetch) => fetch.process_response(&response, body_bytes),
        ProcessResponseConsumeBody::Preload(fetch) => fetch.process_response(&response, body_bytes),
        ProcessResponseConsumeBody::Prefetch(fetch) => fetch.process_response(&response),
    }
}

fn fetch(
    vm: &Vm,
    settings_object: &CppEnvironmentSettingsObject,
    request: &CppRequest,
    process_response_consume_body: ProcessResponseConsumeBody,
) -> CppFetchController {
    let steps = PROCESS_RESPONSE_CONSUME_BODY_CLASS.allocate(vm, |_| process_response_consume_body);
    // SAFETY: The settings object, the request and the cell are live, and LibWeb returns a live fetch controller.
    unsafe {
        CppFetchController::from_raw(web_html_link_element_fetch(
            settings_object.as_ptr(),
            request.as_ptr(),
            steps.as_ptr().cast(),
        ))
    }
}

/// https://html.spec.whatwg.org/multipage/semantics.html#create-link-options-from-element
fn create_link_options_from_element(el: &CppElement) -> LinkProcessingOptions {
    // 1. Let document be el's node document.
    let document = el.document();

    // 2. Let options be a new link processing options with
    let mut options = LinkProcessingOptions {
        href: Utf16String::default(),
        integrity: Utf16String::default(),
        r#type: Utf16String::default(),
        destination: None,

        // crossorigin
        //     the state of el's crossorigin content attribute
        crossorigin: cors_setting_attribute_from_keyword(el.attribute("crossorigin").as_ref()),

        // referrer policy
        //     the state of el's referrerpolicy content attribute
        referrer_policy: referrer_policy_state(el.attribute("referrerpolicy").as_ref()),

        // source set
        //     el's source set
        // NB: The preload steps, which alone use it, set it.
        source_set: None,

        // base URL
        //     document's document base URL
        base_url: document.base_url(),

        // environment
        //     document's relevant settings object
        environment: document.relevant_settings_object(),

        // policy container
        //     document's policy container
        policy_container: document.policy_container(),

        // document
        //     document
        document: Some(document),

        // cryptographic nonce metadata
        //     the current value of el's [[CryptographicNonce]] internal slot
        cryptographic_nonce_metadata: nonce_of_element(el),

        // fetch priority
        //     the state of el's fetchpriority content attribute
        fetch_priority: fetch_priority_state(el.attribute("fetchpriority").as_ref()),
    };

    // 3. If el has an href attribute, then set options's href to the value of el's href attribute.
    if let Some(href) = el.attribute("href") {
        options.href = href;
    }

    // 4. If el has an integrity attribute, then set options's integrity to the value of el's integrity content
    //    attribute.
    if let Some(integrity) = el.get_attribute_ns(None, &Utf16FlyString::from_utf8("integrity")) {
        options.integrity = integrity;
    }

    // 5. If el has a type attribute, then set options's type to the value of el's type attribute.
    if let Some(r#type) = el.attribute("type") {
        options.r#type = r#type;
    }

    // FIXME: 6. Assert: options's href is not the empty string, or options's source set is not null.
    //           A link element with neither an href or an imagesrcset does not represent a link.

    // 7. Return options.
    options
}

/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#referrer-policy-attribute
fn referrer_policy_state(value: Option<&Utf16String>) -> ReferrerPolicy {
    ReferrerPolicy::from_index(referrer_policy_attribute_state(value.map(Utf16String::as_units)) as u8)
}

/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#fetch-priority-attribute
fn fetch_priority_state(value: Option<&Utf16String>) -> RequestPriority {
    value
        .and_then(request_priority_from_string)
        .unwrap_or(RequestPriority::Auto)
}

/// https://html.spec.whatwg.org/multipage/semantics.html#create-a-link-request
fn create_a_link_request(options: &LinkProcessingOptions) -> Option<CppRequest> {
    // 1. Assert: options's href is not the empty string.
    assert!(!options.href.is_empty());

    // 2. Let url be the result of encoding-parsing a URL given options's href, relative to options's base URL.
    // FIXME: Spec issue: We should be parsing this URL relative to a document or environment settings object.
    //        https://github.com/whatwg/html/issues/9715
    let url = parse_url((&options.href).into(), Some(&options.base_url));

    // 3. If url is failure, then return null.
    let url = url?;

    // 4. Let request be the result of creating a potential-CORS request given url, options's destination, and
    //    options's crossorigin.
    let request = create_a_potential_cors_request(&url, options.destination, options.crossorigin);

    // 5. Set request's policy container to options's policy container.
    // AD-HOC: A clone of it, so that the request and its redirects keep the policies its document had when the request
    //         was created, its CSP list included, as a request whose policy container is "client" keeps its client's.
    request.set_policy_container(&options.policy_container.clone_policy_container());

    // 6. Set request's integrity metadata to options's integrity.
    request.set_integrity_metadata(&options.integrity);

    // 7. Set request's cryptographic nonce metadata to options's cryptographic nonce metadata.
    request.set_cryptographic_nonce_metadata(&options.cryptographic_nonce_metadata);

    // 8. Set request's referrer policy to options's referrer policy.
    request.set_referrer_policy(options.referrer_policy as u8);

    // 9. Set request's client to options's environment.
    request.set_client(&FetchClient::SettingsObject(options.environment.clone()));

    // 10. Set request's priority to options's fetch priority.
    request.set_priority(options.fetch_priority as u8);

    // 11. Return request.
    Some(request)
}

#[derive(Trace)]
struct DefaultFetch {
    element: CppElement,
    #[gc(untraced)]
    fetch_generation: u64,
    #[gc(untraced)]
    request_url: Url,
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_link_element_default_fetch_and_process_the_linked_resource(
    el: &LentCppCell<cpp_class::Element>,
) {
    default_fetch_and_process_the_linked_resource(el.vm(), &CppElement::from_lent(el));
}

/// https://html.spec.whatwg.org/multipage/semantics.html#default-fetch-and-process-the-linked-resource
fn default_fetch_and_process_the_linked_resource(vm: &Vm, el: &CppElement) {
    // 1. Let options be the result of creating link options from el.
    let options = create_link_options_from_element(el);

    // 2. Let request be the result of creating a link request given options.
    let request = create_a_link_request(&options);

    // 3. If request is null, then return.
    let Some(request) = request else {
        // AD-HOC: The style sheet of an earlier fetch no longer applies.
        // SAFETY: The element is live.
        unsafe { web_html_link_element_remove_associated_css_style_sheet(el.as_ptr()) };
        return;
    };

    // 4. Run the linked resource fetch setup steps, given el and request. If the result is false, then return.
    if !linked_resource_fetch_setup_steps(el, &request) {
        return;
    }

    // 5. Set request's initiator type to "css" if el's rel attribute contains the keyword stylesheet; "link" otherwise.
    if link_types_of(el.on_main_thread(), el.cell()) & LINK_TYPE_STYLESHEET != 0 {
        request.set_initiator_type(InitiatorType::Css);
    } else {
        request.set_initiator_type(InitiatorType::Link);
    }

    // 6. Fetch request with processResponseConsumeBody set to the following steps given response response and null,
    //    failure, or a byte sequence bodyBytes:
    // NB: DefaultFetch::process_response() runs these steps.
    let steps = ProcessResponseConsumeBody::Default(DefaultFetch {
        element: el.clone(),
        fetch_generation: fetch_generation_of(el),
        request_url: request.parsed_url(),
    });
    let controller = fetch(vm, &el.relevant_settings_object(), &request, steps);
    set_fetch_controller(el, Some(&controller));

    // AD-HOC: A stopped fetch, such as one of a document that was stopped, never processes its response. Stop blocking
    //         scripts, rendering and the load event on it then, as if the user agent had given up on loading it.
    controller.set_stop_steps(vm, LinkFetch::current(vm, el), |_, fetch| {
        let Some(el) = fetch.element() else {
            return;
        };
        set_fetch_controller(&el, None);
        // SAFETY: The element is live.
        unsafe { web_html_link_element_stop_blocking_on_style_sheet(el.as_ptr()) };
    });
}

impl DefaultFetch {
    /// Step 6 of https://html.spec.whatwg.org/multipage/semantics.html#default-fetch-and-process-the-linked-resource
    fn process_response(&self, response: &CppResponseView, body_bytes: BodyBytes<'_>) {
        // "if, since the resource in question was fetched, it has become appropriate to fetch it again"
        if self.fetch_generation != fetch_generation_of(&self.element) {
            return;
        }
        set_fetch_controller(&self.element, None);

        // NB: The unsafe response below is always CORS-same-origin, so determine the origin-clean flag beforehand.
        let origin_clean = response.is_cors_same_origin();

        // FIXME: If the response is CORS cross-origin, we must use its internal response to query any of its data. See:
        //        https://github.com/whatwg/html/issues/9355
        let response = response.unsafe_response();

        // 1. Let success be true.
        let mut success = true;

        // 2. If either of the following conditions are met:
        // - bodyBytes is null or failure; or
        // - response's status is not an ok status,
        // then set success to false.
        let mut successful_body_bytes = core::ptr::null();
        match body_bytes {
            BodyBytes::ByteSequence(body_bytes) if is_ok_status(response.status()) => {
                successful_body_bytes = core::ptr::from_ref(body_bytes);
            }
            _ => success = false,
        }

        // FIXME: 3. Otherwise, wait for the link resource's critical subresources to finish loading.

        // 4. Process the linked resource given el, success, response, and bodyBytes.
        // SAFETY: The element and the response are live, and the URL and the bytes are lent for the call.
        unsafe {
            web_html_link_element_process_linked_resource(
                self.element.as_ptr(),
                success,
                &RustUrl::from_url(&self.request_url),
                response.as_ptr(),
                origin_clean,
                successful_body_bytes,
            );
        }
    }
}

/// https://html.spec.whatwg.org/multipage/semantics.html#linked-resource-fetch-setup-steps
fn linked_resource_fetch_setup_steps(el: &CppElement, request: &CppRequest) -> bool {
    let link_types = link_types_of(el.on_main_thread(), el.cell());
    if link_types & LINK_TYPE_ICON != 0 {
        return icon_linked_resource_fetch_setup_steps(request);
    }
    if link_types & LINK_TYPE_STYLESHEET != 0 {
        // SAFETY: The element and the request are live.
        return unsafe {
            web_html_link_element_stylesheet_linked_resource_fetch_setup_steps(el.as_ptr(), request.as_ptr())
        };
    }
    true
}

/// https://html.spec.whatwg.org/multipage/links.html#rel-icon:linked-resource-fetch-setup-steps
fn icon_linked_resource_fetch_setup_steps(request: &CppRequest) -> bool {
    // 1. Set request's destination to "image".
    request.set_destination(Destination::Image);

    // 2. Return true.
    true
}

/// https://html.spec.whatwg.org/multipage/links.html#link-type-dns-prefetch:fetch-and-process-the-linked-resource-2
#[unsafe(no_mangle)]
pub extern "C" fn web_html_link_element_fetch_and_process_the_linked_dns_prefetch_resource(
    el: &LentCppCell<cpp_class::Element>,
) {
    let el = CppElement::from_lent(el);
    let Some(href) = el.attribute("href") else {
        return;
    };

    // 1. Let url be the result of encoding-parsing a URL given el's href attribute's value, relative to el's node
    //    document.
    let document = el.document();
    let url = document.encoding_parse_url(&href);

    // 2. If url is failure, then return.
    let Some(url) = url else {
        return;
    };

    // FIXME: 3. Let partitionKey be the result of determining the network partition key given el's node document's
    //           relevant settings object.

    // 4. The user agent should resolve an origin given partitionKey and url's origin.
    // FIXME: This should go through Fetch: https://fetch.spec.whatwg.org/#resolve-an-origin
    // AD-HOC: Until then, keep an SVG image off the network as Fetch would.
    if document.is_decoded_svg() {
        return;
    }
    // SAFETY: The document is live, and the URLs are lent for the call.
    unsafe {
        web_loader_prefetch_dns(
            document.as_ptr(),
            &RustUrl::from_url(&url),
            &RustUrl::from_url(&document.fallback_base_url()),
        );
    }
}

/// https://html.spec.whatwg.org/multipage/links.html#link-type-preconnect:fetch-and-process-the-linked-resource-2
#[unsafe(no_mangle)]
pub extern "C" fn web_html_link_element_fetch_and_process_the_linked_preconnect_resource(
    el: &LentCppCell<cpp_class::Element>,
) {
    // The fetch and process the linked resource steps for this type of linked resource, given a link element el, are to
    // create link options from el and to preconnect given the result.
    preconnect(&create_link_options_from_element(&CppElement::from_lent(el)));
}

/// https://html.spec.whatwg.org/multipage/links.html#link-type-preload:fetch-and-process-the-linked-resource-2
#[unsafe(no_mangle)]
pub extern "C" fn web_html_link_element_fetch_and_process_the_linked_preload_resource(
    el: &LentCppCell<cpp_class::Element>,
) {
    let vm = el.vm();
    let el = CppElement::from_lent(el);

    // 1. Update the source set for el.
    let source_set = source_set_of_link_element(el.on_main_thread(), el.cell());

    // 2. Let options be the result of creating link options from el.
    let mut options = create_link_options_from_element(&el);
    options.source_set = Some(source_set);

    // 3. Let destination be the result of translating the keyword representing the state of el's as attribute.
    let destination = translate_a_preload_destination(&el.attribute("as").unwrap_or_default());

    // 4. If destination is null, then return.
    let Some(destination) = destination else {
        return;
    };

    // 5. Set options's destination to destination.
    options.destination = destination;

    // 6. Preload options, with the following steps given a response response:
    // NB: LinkFetch::preload_complete() runs these steps. The preload's fetch is not stopped when el is fetched again,
    //     since other fetches may be waiting on it as a consumer of the preloaded resource.
    preload(vm, &mut options, Some(LinkFetch::current(vm, &el)));
}

/// Steps 4 to 14 of
/// https://html.spec.whatwg.org/multipage/links.html#link-type-modulepreload:fetch-and-process-the-linked-resource
#[unsafe(no_mangle)]
pub extern "C" fn web_html_link_element_fetch_and_process_the_linked_modulepreload_resource(
    el: &LentCppCell<cpp_class::Element>,
    destination: Destination,
) {
    let vm = el.vm();
    let el = CppElement::from_lent(el);
    let document = el.document();

    // 4. Let url be the result of encoding-parsing a URL given el's href attribute's value, relative to el's node
    //    document.
    let url = document.encoding_parse_url(&el.attribute("href").unwrap_or_default());

    // 5. If url is failure, then return.
    let Some(url) = url else {
        return;
    };

    // 6. Let settings object be el's node document's relevant settings object.
    let settings_object = document.relevant_settings_object();

    // 7. Let credentials mode be the CORS settings attribute credentials mode for el's crossorigin attribute.
    let credentials_mode = cors_settings_attribute_credentials_mode(cors_setting_attribute_from_keyword(
        el.attribute("crossorigin").as_ref(),
    ));

    // 8. Let cryptographic nonce be el.[[CryptographicNonce]].
    let cryptographic_nonce = nonce_of_element(&el);

    // 9. Let integrity metadata be the value of el's integrity attribute, if it is specified, or the empty string
    //    otherwise.
    // 10. If el does not have an integrity attribute, then set integrity metadata to the result of resolving a module
    //     integrity metadata with url and settings object.
    let integrity_metadata = el
        .attribute("integrity")
        .unwrap_or_else(|| resolve_a_module_integrity_metadata(vm, &url, settings_object.realm()));

    // 11. Let referrer policy be the current state of el's referrerpolicy attribute.
    let referrer_policy = referrer_policy_state(el.attribute("referrerpolicy").as_ref());

    // 12. Let fetch priority be the current state of el's fetchpriority attribute.
    let fetch_priority = fetch_priority_state(el.attribute("fetchpriority").as_ref());

    // 13. Let options be a script fetch options whose cryptographic nonce is cryptographic nonce, integrity metadata is
    //     integrity metadata, parser metadata is "not-parser-inserted", credentials mode is credentials mode, referrer
    //     policy is referrer policy, and fetch priority is fetch priority.
    let options = ScriptFetchOptions {
        cryptographic_nonce,
        integrity_metadata,
        parser_metadata: ParserMetadata::NotParserInserted,
        credentials_mode,
        referrer_policy,
        render_blocking: false,
        fetch_priority,
    };

    // 14. Fetch a modulepreload module script graph given url, destination, settings object, options, and with the
    //     following steps given result:
    // NB: LinkFetch::modulepreload_complete() runs these steps.
    let on_complete = OnFetchScriptComplete::FireEventAtLink(LinkFetch::current(vm, &el));
    fetch_a_modulepreload_module_script_graph(vm, url, destination, &settings_object, options, on_complete);
}

#[derive(Trace)]
struct PrefetchFetch {
    element: CppElement,
    #[gc(untraced)]
    fetch_generation: u64,
}

/// Steps 2 to 7 of
/// https://html.spec.whatwg.org/multipage/links.html#link-type-prefetch:fetch-and-process-the-linked-resource-2
#[unsafe(no_mangle)]
pub extern "C" fn web_html_link_element_fetch_and_process_the_linked_prefetch_resource(
    el: &LentCppCell<cpp_class::Element>,
) {
    let vm = el.vm();
    let el = CppElement::from_lent(el);

    // 2. Let options be the result of creating link options from el.
    let options = create_link_options_from_element(&el);

    // 3. Let request be the result of creating a link request given options.
    let request = create_a_link_request(&options);

    // 4. If request is null, then return.
    let Some(request) = request else {
        return;
    };

    // 5. Set request's initiator to "prefetch".
    request.set_initiator(Initiator::Prefetch);

    // 6. Let processPrefetchResponse be the following steps given a response response and null, failure, or a byte
    //    sequence bytesOrNull:
    // NB: PrefetchFetch::process_response() runs these steps.
    let process_prefetch_response = ProcessResponseConsumeBody::Prefetch(PrefetchFetch {
        element: el.clone(),
        fetch_generation: fetch_generation_of(&el),
    });

    // 7. The user agent should fetch request, with processResponseConsumeBody set to processPrefetchResponse. User
    //    agents may delay the fetching of request to prioritize other requests that are necessary for the current
    //    document.
    let controller = fetch(vm, &el.relevant_settings_object(), &request, process_prefetch_response);
    set_fetch_controller(&el, Some(&controller));
}

impl PrefetchFetch {
    /// Step 6 of
    /// https://html.spec.whatwg.org/multipage/links.html#link-type-prefetch:fetch-and-process-the-linked-resource-2
    fn process_response(&self, response: &CppResponseView) {
        if self.fetch_generation != fetch_generation_of(&self.element) {
            return;
        }
        set_fetch_controller(&self.element, None);

        // 1. If response is a network error, fire an event named error at el.
        if response.is_network_error() {
            fire_an_event(&self.element, "error");
        }
        // 2. Otherwise, fire an event named load at el.
        else {
            fire_an_event(&self.element, "load");
        }
    }
}

/// https://html.spec.whatwg.org/multipage/links.html#preconnect
fn preconnect(options: &LinkProcessingOptions) {
    // 1. If options's href is an empty string, return.
    if options.href.is_empty() {
        return;
    }

    // 2. Let url be the result of encoding-parsing a URL given options's href, relative to options's base URL.
    // FIXME: Spec issue: We should be parsing this URL relative to a document or environment settings object.
    //        https://github.com/whatwg/html/issues/9715
    let url = parse_url((&options.href).into(), Some(&options.base_url));

    // 3. If url is failure, then return.
    let Some(url) = url else {
        return;
    };

    // 4. If url's scheme is not an HTTP(S) scheme, then return.
    if !matches!(url.scheme(), "http" | "https") {
        return;
    }

    // FIXME: 5. Let partitionKey be the result of determining the network partition key given options's environment.
    // FIXME: 6. Let useCredentials be true.
    // FIXME: 7. If options's crossorigin is Anonymous and options's origin does not have the same origin as url's
    //           origin, then set useCredentials to false.

    // 8. The user agent should obtain a connection given partitionKey, url, and useCredentials.
    // FIXME: This should go through Fetch: https://fetch.spec.whatwg.org/#concept-connection-obtain
    // AD-HOC: Until then, keep an SVG image off the network as Fetch would.
    if options.document.as_ref().is_some_and(CppDocument::is_decoded_svg) {
        return;
    }

    let source_url = match &options.document {
        Some(document) => document.fallback_base_url(),
        None => options.environment.api_base_url(),
    };
    // SAFETY: The document is null or live, and the URLs are lent for the call.
    unsafe {
        web_loader_preconnect(
            options
                .document
                .as_ref()
                .map_or(core::ptr::null_mut(), CppDocument::as_ptr),
            &RustUrl::from_url(&url),
            &RustUrl::from_url(&source_url),
        );
    }
}

#[derive(Trace)]
struct PreloadFetch {
    document: Option<CppDocument>,
    process_response: Option<LinkFetch>,
    entry: CppPreloadEntry,
}

/// https://html.spec.whatwg.org/multipage/links.html#preload
fn preload(vm: &Vm, options: &mut LinkProcessingOptions, process_response: Option<LinkFetch>) {
    // 1. If options's type doesn't match options's destination, then return.
    if !type_matches_destination(options.r#type.as_units(), options.destination) {
        return;
    }

    // 2. If options's destination is "image" and options's source set is not null:
    if options.destination == Some(Destination::Image)
        && let Some(source_set) = &options.source_set
    {
        // 1. Assert: options's document is not null.
        assert!(options.document.is_some());

        // 2. Let selected be the result of selecting an image source from a source set given options's source set and
        //    options's document.
        let selected = source_set.select_an_image_source(device_pixel_ratio(&options.environment));

        // 3. If selected is null, then return.
        let Some((selected_url, _)) = selected else {
            return;
        };

        // 4. Set options's href to selected[0].
        options.href = selected_url;
    }
    if options.href.is_empty() {
        return;
    }

    // 3. Let request be the result of creating a link request given options.
    let request = create_a_link_request(options);

    // 4. If request is null, then return.
    let Some(request) = request else {
        return;
    };

    // FIXME: 5. Let unsafeEndTime be 0.

    // 6. Let entry be a new preload entry whose integrity metadata is options's integrity.
    let entry = CppPreloadEntry::create(&options.integrity);

    // 7. Let key be the result of creating a preload key given request.
    let key = CppPreloadKey::create(&request);

    // 8. If options's document is null, then set request's initiator type to "early hint".
    if options.document.is_none() {
        request.set_initiator_type(InitiatorType::EarlyHint);
    }
    // AD-HOC: Otherwise, set request's initiator type to "link", as the default fetch and process the linked resource
    //         steps do. Without an initiator type, the preload is never reported to Resource Timing, but other engines
    //         report it with an initiatorType of "link". Fetch then reports the timing itself once the body is read.
    else {
        request.set_initiator_type(InitiatorType::Link);
    }

    // 9. Let controller be null.
    // NB: The entry holds controller.

    // 10. Let reportTiming given a Document document be to report timing for controller given document's relevant global
    //     object.
    // NB: This is report_timing().

    // 11. Set controller to the result of fetching request, with processResponseConsumeBody set to the following steps
    //     given a response response and null, failure, or a byte sequence bodyBytes:
    // NB: PreloadFetch::process_response() runs these steps.
    let steps = ProcessResponseConsumeBody::Preload(PreloadFetch {
        document: options.document.clone(),
        process_response,
        entry: entry.clone(),
    });
    let controller = fetch(vm, &options.environment, &request, steps);
    entry.set_controller(&controller);

    // AD-HOC: A stopped preload cancels its entry, so no consumer waits for a response that may never come.
    controller.set_stop_steps(vm, entry.clone(), |_, entry| entry.cancel());

    // 12. Let commit be the following steps given a Document document:
    let commit = |document: &CppDocument| {
        // 1. If entry's response is not null, then call reportTiming given document.
        if entry.has_response() {
            report_timing(&entry, document);
        }

        // 2. Set document's map of preloaded resources[key] to entry.
        set_preloaded_resource(document, &key, &entry);
    };

    // 13. If options's document is null, then set options's on document ready to commit. Otherwise, call commit with
    //     options's document.
    // FIXME: Set options's on document ready to commit.
    if let Some(document) = &options.document {
        commit(document);
    }
}

/// Step 10 of https://html.spec.whatwg.org/multipage/links.html#preload
fn report_timing(entry: &CppPreloadEntry, document: &CppDocument) {
    entry.controller().report_timing(&document.relevant_settings_object());
}

impl PreloadFetch {
    /// Step 11 of https://html.spec.whatwg.org/multipage/links.html#preload
    fn process_response(&self, response: &CppResponseView, body_bytes: BodyBytes<'_>) {
        // FIXME: If the response is CORS cross-origin, we must use its internal response to query any of its data. See:
        //        https://github.com/whatwg/html/issues/9355
        // NB: Step 1 sets the body of a clone of response, so the response fetch delivered never changes. Nothing can
        //     observe the difference.
        // NB: Keep the filtered response, which main fetch uses as is. Unfiltered, it would be treated as same-origin.
        let mut response = CppResponse::clone_of(response);

        // 1. If bodyBytes is a byte sequence, then set response's body to bodyBytes as a body.
        if let BodyBytes::ByteSequence(body_bytes) = body_bytes {
            response.set_unsafe_body(body_bytes);
        }
        // 2. Otherwise, set response to a network error.
        else {
            response = CppResponse::network_error("Expected preload response to contain a body");
        }

        // FIXME: 3. Set unsafeEndTime to the unsafe shared current time.

        // 4. If options's document is not null, then call reportTiming given options's document.
        // AD-HOC: Only when reading the body failed. A preload with a document has the "link" initiator type (see
        //         above), so fetch has already reported its timing once the body was read, and reporting it again would
        //         add a second entry. Fetch does not report a failed body read.
        if let Some(document) = &self.document
            && matches!(body_bytes, BodyBytes::Failure)
        {
            report_timing(&self.entry, document);
        }

        // 5. If entry's on response available is null, then set entry's response to response; otherwise call entry's
        //    on response available given response.
        // AD-HOC: A cancelled entry takes no response, and an entry gives its response once.
        if !self.entry.has_on_response_available() {
            if !self.entry.cancelled() {
                self.entry.set_response(&response);
            }
        } else {
            self.entry.take_and_call_on_response_available(&response);
        }

        // 6. If processResponse is given, then call processResponse with response.
        if let Some(process_response) = &self.process_response {
            process_response.preload_complete(&response);
        }
    }
}

fn modulepreload(vm: &Vm, options: &LinkProcessingOptions) {
    if options.href.is_empty() {
        return;
    }

    let Some(url) = parse_url((&options.href).into(), Some(&options.base_url)) else {
        return;
    };

    let settings_object = &options.environment;

    let mut integrity_metadata = options.integrity.clone();
    if integrity_metadata.is_empty() {
        integrity_metadata = resolve_a_module_integrity_metadata(vm, &url, settings_object.realm());
    }

    let script_fetch_options = ScriptFetchOptions {
        cryptographic_nonce: options.cryptographic_nonce_metadata.clone(),
        integrity_metadata,
        parser_metadata: ParserMetadata::NotParserInserted,
        credentials_mode: cors_settings_attribute_credentials_mode(options.crossorigin),
        referrer_policy: options.referrer_policy,
        render_blocking: false,
        fetch_priority: options.fetch_priority,
    };

    fetch_a_modulepreload_module_script_graph(
        vm,
        url,
        options.destination.expect("a modulepreload has a destination"),
        settings_object,
        script_fetch_options,
        OnFetchScriptComplete::EmptyAlgorithm,
    );
}

/// https://html.spec.whatwg.org/multipage/semantics.html#extract-links-from-headers
fn extract_links_from_headers(headers: &CppHeaderList, response_url: &Url) -> Vec<Link> {
    // 1. Let links be a new list.
    let mut links = Vec::new();

    // 2. Let rawLinkHeaders be the result of getting, decoding, and splitting `Link` from headers.
    // AD-HOC: Keep a URL that contains a comma in one piece, matching other engines. See:
    //         https://github.com/whatwg/html/issues/11468
    let Some(value) = headers.get(b"Link") else {
        return links;
    };
    let raw_link_headers = get_decode_and_split_link_header_value(&value);

    // NB: The URL of the representation has no fragment, since a request target never has one.
    let mut representation_url = response_url.clone();
    representation_url.set_fragment(None);

    // 3. For each linkHeader of rawLinkHeaders:
    for link_header in raw_link_headers {
        // 1. Let linkObject be the result of parsing linkHeader. [WEBLINK]
        // NB: Parsing yields one link object for each relation type, and none if linkHeader is not a link.
        for link_object in parse_link_field_value(&link_header, &representation_url) {
            // 2. If linkObject["target_uri"] does not exist, then continue.
            if link_object.target_uri.is_none() {
                continue;
            }

            // AD-HOC: Skip a link whose anchor makes it about another resource. RFC 8288 forbids processing a link
            //         without applying its anchor. See: https://www.rfc-editor.org/rfc/rfc8288#section-3.2
            if link_object.context_uri.as_deref() != Some(&representation_url) {
                continue;
            }

            // 3. Append linkObject to links.
            links.push(link_object);
        }
    }

    // 4. Return links.
    links
}

/// NB: Laid out as HTMLLinkElement::LinkHeaderPhase in HTML/HTMLLinkElement.h.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
#[allow(dead_code, reason = "C++ passes the phase")]
pub enum LinkHeaderPhase {
    PreMedia,
    Media,
}

/// https://html.spec.whatwg.org/multipage/semantics.html#process-link-headers
///
/// # Safety
///
/// `response_header_list` must be a header list that the caller hands over a reference to, and `response_url` a valid
/// URL.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_process_link_headers(
    document: &LentCppCell<cpp_class::Document>,
    response_header_list: *mut c_void,
    response_url: &RustUrl,
    phase: LinkHeaderPhase,
) {
    // SAFETY: Guaranteed by the caller.
    let (response_header_list, response_url) =
        unsafe { (CppHeaderList::adopt(response_header_list), response_url.to_url()) };
    process_link_headers(
        document.vm(),
        &CppDocument::from_lent(document),
        &response_header_list,
        &response_url,
        phase,
    );
}

/// https://html.spec.whatwg.org/multipage/semantics.html#process-link-headers
fn process_link_headers(
    vm: &Vm,
    document: &CppDocument,
    response_header_list: &CppHeaderList,
    response_url: &Url,
    phase: LinkHeaderPhase,
) {
    // 1. Let links be the result of extracting links from response's header list.
    let links = extract_links_from_headers(response_header_list, response_url);

    // 2. For each linkObject in links:
    for link_object in links {
        // 1. Let rel be linkObject["relation_type"].
        let rel = link_object.relation_type.as_str();

        // OPTIMIZATION: Step 9 does nothing for any other relation type.
        if !matches!(rel, "preconnect" | "preload" | "modulepreload") {
            continue;
        }

        // 2. Let attribs be linkObject["target_attributes"].
        let attribs = |name: &str| link_object.target_attribute(name);

        // 3. Let expectedPhase be "media" if either "srcset", "imagesrcset", or "media" exist in attribs; otherwise
        //    "pre-media".
        let expected_phase =
            if attribs("srcset").is_some() || attribs("imagesrcset").is_some() || attribs("media").is_some() {
                LinkHeaderPhase::Media
            } else {
                LinkHeaderPhase::PreMedia
            };

        // 4. If expectedPhase is not phase, then continue.
        if expected_phase != phase {
            continue;
        }

        // 5. If attribs["media"] exists and attribs["media"] does not match the environment, then continue.
        if let Some(media) = attribs("media") {
            let media = NativeMediaList::parse(Utf16String::from_utf8(media).as_units());
            if !matches_the_environment(&media, document.as_ptr()) {
                continue;
            }
        }

        // 6. Let options be a new link processing options with
        let target_uri = link_object.target_uri.as_ref().expect("an extracted link has a target");
        let target_uri = Utf16String::from_utf8(target_uri.serialize(ExcludeFragment::No));
        let mut options = LinkProcessingOptions {
            // href
            //     linkObject["target_uri"]
            href: target_uri.clone(),

            integrity: Utf16String::default(),
            r#type: Utf16String::default(),
            cryptographic_nonce_metadata: Utf16String::default(),
            destination: None,
            crossorigin: CORSSettingAttribute::NoCORS,
            referrer_policy: ReferrerPolicy::Empty,
            source_set: None,

            // base URL
            //     doc's document base URL
            // AD-HOC: Use the response's URL instead, so that a base element parsed before the "media" phase does not
            //         apply to the URLs of a source set, matching other engines. See:
            //         https://github.com/whatwg/html/issues/8330
            base_url: response_url.clone(),

            // environment
            //     doc's relevant settings object
            environment: document.relevant_settings_object(),

            // policy container
            //     doc's policy container
            policy_container: document.policy_container(),

            // document
            //     doc
            document: Some(document.clone()),

            fetch_priority: RequestPriority::Auto,
        };

        // 7. Apply link options from parsed header attributes to options given attribs and rel. If that returned
        //    false, then return.
        // AD-HOC: Skip only this link, matching other engines.
        if !apply_link_options_from_parsed_header_attributes(&mut options, &link_object) {
            continue;
        }

        // 8. If attribs["imagesrcset"] exists and attribs["imagesizes"] exists, then set options's source set to the
        //    result of creating a source set given linkObject["target_uri"], attribs["imagesrcset"],
        //    attribs["imagesizes"], and null.
        // AD-HOC: Create the source set when attribs["imagesizes"] does not exist as well, as for the element and
        //         matching other engines.
        if let Some(image_srcset) = attribs("imagesrcset") {
            options.source_set = Some(create_a_source_set_for_document(
                on_main_thread(vm),
                document.cell(),
                target_uri,
                Utf16String::from_utf8(image_srcset),
                &Utf16String::from_utf8(attribs("imagesizes").unwrap_or_default()),
            ));
        }

        // 9. Run the process a link header steps for rel given options.
        match rel {
            "preconnect" => preconnect(&options),
            "preload" => preload(vm, &mut options, None),
            // AD-HOC: The process a link header steps for modulepreload are to do nothing. Fetch the module script graph
            //         as the element does instead, matching other engines. See: https://github.com/whatwg/html/pull/7862
            "modulepreload" => modulepreload(vm, &options),
            _ => {}
        }
    }
}

/// https://html.spec.whatwg.org/multipage/semantics.html#apply-link-options-from-parsed-header-attributes
fn apply_link_options_from_parsed_header_attributes(options: &mut LinkProcessingOptions, link_object: &Link) -> bool {
    let attribs = |name: &str| link_object.target_attribute(name);

    // 1. If rel is "preload":
    if link_object.relation_type == "preload" {
        // 1. If attribs["as"] does not exist, then return false.
        let Some(r#as) = attribs("as") else {
            return false;
        };

        // 2. Let destination be the result of translating attribs["as"].
        let destination = translate_a_preload_destination(&Utf16String::from_utf8(r#as));

        // 3. If destination is null, then return false.
        let Some(destination) = destination else {
            return false;
        };

        // 4. Set options's destination to destination.
        options.destination = destination;
    }
    // AD-HOC: Set options's destination for modulepreload as well, from attribs["as"] as the element does.
    else if link_object.relation_type == "modulepreload" {
        let r#as = Utf16String::from_utf8(attribs("as").unwrap_or_default());
        let Some(destination) = module_preload_destination(r#as.as_units()) else {
            return false;
        };
        options.destination = Some(destination);
    }

    // 2. If attribs["crossorigin"] exists and is an ASCII case-insensitive match for one of the CORS settings attribute
    //    keywords, then set options's crossorigin to the CORS settings attribute state corresponding to that keyword.
    if let Some(crossorigin) = attribs("crossorigin") {
        if crossorigin.is_empty() || crossorigin.eq_ignore_ascii_case("anonymous") {
            options.crossorigin = CORSSettingAttribute::Anonymous;
        } else if crossorigin.eq_ignore_ascii_case("use-credentials") {
            options.crossorigin = CORSSettingAttribute::UseCredentials;
        }
    }

    // 3. If attribs["integrity"] exists, then set options's integrity to attribs["integrity"].
    if let Some(integrity) = attribs("integrity") {
        options.integrity = Utf16String::from_utf8(integrity);
    }

    // 4. If attribs["referrerpolicy"] exists and is an ASCII case-insensitive match for some referrer policy, then set
    //    options's referrer policy to that referrer policy.
    // NB: Without a match, this is the empty string, which options's referrer policy already is.
    if let Some(referrer_policy) = attribs("referrerpolicy") {
        options.referrer_policy = referrer_policy_state(Some(&Utf16String::from_utf8(referrer_policy)));
    }

    // 5. If attribs["nonce"] exists, then set options's nonce to attribs["nonce"].
    if let Some(nonce) = attribs("nonce") {
        options.cryptographic_nonce_metadata = Utf16String::from_utf8(nonce);
    }

    // 6. If attribs["type"] exists, then set options's type to attribs["type"].
    if let Some(r#type) = attribs("type") {
        options.r#type = Utf16String::from_utf8(r#type);
    }

    // 7. If attribs["fetchpriority"] exists and is an ASCII case-insensitive match for a fetch priority attribute
    //    keyword, then set options's fetch priority to that fetch priority attribute keyword.
    if let Some(fetch_priority) = attribs("fetchpriority")
        && let Some(fetch_priority) = request_priority_from_string(&Utf16String::from_utf8(fetch_priority))
    {
        options.fetch_priority = fetch_priority;
    }

    // 8. Return true.
    true
}

/// https://html.spec.whatwg.org/multipage/semantics.html#dom-link-rellist
pub(crate) fn rel_list(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<DOMTokenList>> {
    reflected_token_list(this, cx, TokenListAttribute::Rel)
}

/// https://html.spec.whatwg.org/multipage/semantics.html#dom-link-sizes
pub(crate) fn sizes(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<DOMTokenList>> {
    reflected_token_list(this, cx, TokenListAttribute::Sizes)
}

/// https://html.spec.whatwg.org/multipage/semantics.html#dom-link-blocking
pub(crate) fn blocking(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<DOMTokenList>> {
    reflected_token_list(this, cx, TokenListAttribute::Blocking)
}

pub(crate) use crate::css::link_style::sheet;
