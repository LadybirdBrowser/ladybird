/*
 * Copyright (c) 2020-2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023-2026, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The iframe element, https://html.spec.whatwg.org/multipage/iframe-embed-object.html#the-iframe-element
//!
//! See HTML/HTMLIFrameElement.cpp for what its steps ask of C++.

use core::cell::{Cell, RefCell};
use core::ffi::c_void;

use libgc_api::Trace;
use liburl_rust::{BasicParseOptions, RustUrl, Url, basic_parse};

use super::image::{is_lazy, referrer_policy_attribute_state};
use super::navigable_container::{
    InitialInsertion, active_document_of_content_navigable, content_navigable, create_new_child_navigable,
    destroy_the_child_navigable, navigate_an_iframe_or_frame, report_container_state, scrolling_attribute_changed,
    set_potentially_delays_the_load_event, shared_attribute_processing_steps, url_matches_about_blank,
};
use super::presentational_hints::{attribute, attribute_in_no_namespace, has_attribute};
use crate::dom::dispatch::{LOAD, fire_an_event};
use crate::dom::element::as_element;
use crate::dom::element_objects::{PayloadClass, RustPayload, payload_class};
use crate::dom::hooks::{self, IsSubtreeRoot};
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::{DOCUMENT_OPEN_IFRAME_LOAD_IN_PROGRESS, DOCUMENT_OPEN_MUTE_IFRAME_LOAD};
use crate::dom::node_ref::{NodeRef, RawNodeRef};
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::strings::{BorrowedString, units_equal};
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

unsafe extern "C" {
    /// The HTML::SandboxingFlagSet that parsing the sandboxing directive `sandbox`, the raw word of a string, gives.
    fn web_html_iframe_element_parse_sandboxing_directive(sandbox: usize) -> u32;
    fn web_html_iframe_element_start_intersection_observing(iframe: RawNodeRef);
    fn web_html_iframe_element_stop_intersection_observing(iframe: RawNodeRef);
    /// Queues an element task on the DOM manipulation task source that calls
    /// rust_html_iframe_element_run_load_event_steps().
    fn web_html_iframe_element_queue_load_event_steps_task(iframe: RawNodeRef);
    fn web_html_iframe_element_document_delays_the_load_event(document: RawNodeRef) -> bool;
    /// The coarsened shared current time, given the relevant settings object of `iframe`.
    fn web_html_iframe_element_coarsened_shared_current_time(iframe: RawNodeRef) -> f64;
    /// Generates the id of a navigation, and returns the raw word of the string, whose reference passes to the caller.
    fn web_html_iframe_element_generate_a_navigation_id() -> usize;
    /// Marks resource timing for `iframe`, from `start_time` until now, given `url`, a URL::FFI::RustUrl.
    fn web_html_iframe_element_mark_resource_timing(iframe: RawNodeRef, start_time: f64, url: *const c_void);
    fn web_html_iframe_element_dimensions_changed(iframe: RawNodeRef);
    /// Publishes the margins of the body of the content document of `iframe`, which map from its attributes.
    fn web_html_iframe_element_margins_changed(iframe: RawNodeRef);
}

/// NB: An IFrameCore traces nothing, so these must not capture a cell. They take the iframe element instead.
/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#lazy-load-resumption-steps
type LazyLoadResumptionSteps = Box<dyn FnOnce(&mut MainThread<'_>, NodeRef)>;

/// The state of an iframe element.
#[derive(Default)]
pub(crate) struct IFrameCore {
    /// https://fullscreen.spec.whatwg.org/#iframe-fullscreen-flag
    iframe_fullscreen_flag: Cell<bool>,
    /// The HTML::SandboxingFlagSet.
    /// https://html.spec.whatwg.org/multipage/browsers.html#iframe-sandboxing-flag-set
    iframe_sandboxing_flag_set: Cell<u32>,
    /// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#iframe-pending-resource-timing-start-time
    pending_resource_timing_start_time: Cell<Option<f64>>,
    /// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#iframe-pending-resource-timing-url
    pending_resource_timing_url: RefCell<Option<Url>>,
    /// The id of the navigation whose response the pending resource timing is for.
    pending_resource_timing_navigation_id: RefCell<Option<ak::Utf16String>>,
    lazy_load_resumption_steps: RefCell<Option<LazyLoadResumptionSteps>>,
}

// SAFETY: No field holds a cell.
unsafe impl Trace for IFrameCore {
    #[inline(always)]
    fn trace<'c>(&'c self, _: &mut libgc_api::Visitor<'c>) {}
}

impl RustPayload for IFrameCore {
    const NAME: &'static str = "HTMLIFrameElement";

    #[inline(always)]
    fn new() -> Self {
        Self::default()
    }
}

/// The class of the iframe elements, whose state is an IFrameCore.
pub(crate) static PAYLOAD: PayloadClass = payload_class::<IFrameCore>();

#[inline(always)]
fn iframe_core(iframe: &NodeRef) -> &IFrameCore {
    assert!(is_iframe(*iframe));
    // SAFETY: The payload of an iframe element is an IFrameCore.
    unsafe { iframe.payload::<IFrameCore>() }
}

pub(super) fn is_iframe(node: NodeRef) -> bool {
    node.class_id() == NodeClassId::HTMLIFrameElement
}

/// Whether `node` is an iframe element whose iframe fullscreen flag is set.
/// https://fullscreen.spec.whatwg.org/#iframe-fullscreen-flag
pub(crate) fn iframe_fullscreen_flag(node: NodeRef) -> bool {
    is_iframe(node) && iframe_core(&node).iframe_fullscreen_flag.get()
}

/// https://fullscreen.spec.whatwg.org/#iframe-fullscreen-flag
pub(crate) fn unset_iframe_fullscreen_flag(node: NodeRef) {
    if is_iframe(node) {
        iframe_core(&node).iframe_fullscreen_flag.set(false);
    }
}

/// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#the-iframe-element:html-element-post-connection-steps
pub(crate) fn post_connection_steps(main_thread: &mut MainThread<'_>, iframe: NodeRef) {
    // 1. If insertedNode's node document's browsing context is null, then return.
    if !iframe.document_core().has_browsing_context() {
        return;
    }

    // AD-HOC: The check for "not fully active" is to prevent a crash on the dom/nodes/node-appendchild-crash.html WPT
    //         test.
    if !hooks::is_fully_active(main_thread, iframe.document()) {
        return;
    }

    // 2. If insertedNode has a sandbox attribute, then parse the sandboxing directive given the attribute's value and
    //    insertedNode's iframe sandboxing flag set.
    let sandbox = attribute(as_element(main_thread, iframe), ak::fly_string_raw!("sandbox"))
        .map(|sandbox| sandbox.to_utf16_string());
    if let Some(sandbox) = sandbox {
        parse_the_sandboxing_directive(main_thread, iframe, &sandbox);
    }

    // 3. Create a new child navigable for insertedNode.
    create_new_child_navigable(main_thread, iframe);

    // 4. Process the iframe attributes for insertedNode, with initialInsertion set to true.
    process_the_iframe_attributes(main_thread, iframe, InitialInsertion::Yes);
}

/// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#the-iframe-element:html-element-removing-steps
pub(crate) fn removing_steps(
    main_thread: &mut MainThread<'_>,
    iframe: NodeRef,
    _is_subtree_root: IsSubtreeRoot,
    _old_ancestor: NodeRef,
    _old_root: NodeRef,
) {
    // The iframe HTML element removing steps, given removedNode, are to destroy a child navigable given removedNode.
    destroy_the_child_navigable(main_thread, iframe);

    // AD-HOC: A lazy loading iframe's resumption steps navigate its content navigable, which is gone now. Inserting
    //         the iframe again processes its attributes, and lazy loads it anew.
    stop_lazy_loading(main_thread, iframe);
}

/// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#the-iframe-element:html-element-attribute-change-steps
pub(crate) fn attribute_change_steps(
    main_thread: &mut MainThread<'_>,
    iframe: NodeRef,
    name: &QualifiedNameImpl,
    old_value: Option<BorrowedString>,
    _value_changed: bool,
) {
    if name.namespace().is_some() {
        return;
    }
    let local_name = name.local_name().raw_identity();

    match local_name {
        ak::fly_string_raw!("scrolling") => scrolling_attribute_changed(main_thread, iframe),
        ak::fly_string_raw!("width") | ak::fly_string_raw!("height") => {
            // SAFETY: The element is live.
            unsafe { web_html_iframe_element_dimensions_changed(iframe) };
        }
        ak::fly_string_raw!("marginwidth") | ak::fly_string_raw!("marginheight") => {
            // SAFETY: The element is live.
            unsafe { web_html_iframe_element_margins_changed(iframe) };
        }
        _ => {}
    }

    // 1. If localName is loading and oldValue and value are in different lazy loading attribute states, with value in
    //    the Eager state:
    if local_name == ak::fly_string_raw!("loading")
        && is_lazy(old_value.as_ref().map(BorrowedString::units))
        && !is_lazy(attribute_in_no_namespace(as_element(main_thread, iframe), local_name).map(|value| value.units()))
    {
        // 1. Let resumptionSteps be element's lazy load resumption steps.
        // 2. If resumptionSteps is not null, then set element's lazy load resumption steps to null and invoke
        //    resumptionSteps.
        resume_lazy_loading(main_thread, iframe);
    }

    // 2. If element's content navigable is null, then return.
    if content_navigable(iframe).is_none() {
        return;
    }

    // 3. If localName is sandbox:
    if local_name == ak::fly_string_raw!("sandbox") {
        let value =
            attribute_in_no_namespace(as_element(main_thread, iframe), local_name).map(|value| value.to_utf16_string());
        match value {
            // 1. If value is null, then empty element's iframe sandboxing flag set.
            None => iframe_core(&iframe).iframe_sandboxing_flag_set.set(0),
            // 2. Otherwise, parse the sandboxing directive given value and element's iframe sandboxing flag set.
            Some(value) => parse_the_sandboxing_directive(main_thread, iframe, &value),
        }
    }

    // NB: A content navigable whose document another process hosts reads these attributes through its replicated state,
    //     which the UI process keeps current from these reports.
    if matches!(
        local_name,
        ak::fly_string_raw!("sandbox")
            | ak::fly_string_raw!("referrerpolicy")
            | ak::fly_string_raw!("allow")
            | ak::fly_string_raw!("allowfullscreen")
            | ak::fly_string_raw!("name")
    ) {
        report_container_state(main_thread, iframe);
    }

    // 4. If either of the following is true:
    //    - localName is srcdoc; or
    //    - localName is src and element does not have a srcdoc attribute,
    //    then process the iframe attributes for element.
    if local_name == ak::fly_string_raw!("srcdoc")
        || (local_name == ak::fly_string_raw!("src")
            && !has_attribute(as_element(main_thread, iframe), ak::fly_string_raw!("srcdoc")))
    {
        // NB: The UI process creates the permissions policy of the navigable's next document with the container
        //     policy, which these attributes change through the declared origin.
        report_container_state(main_thread, iframe);
        process_the_iframe_attributes(main_thread, iframe, InitialInsertion::No);
    }
}

fn parse_the_sandboxing_directive(_: &mut MainThread<'_>, iframe: NodeRef, sandbox: &ak::Utf16String) {
    // SAFETY: The string is live.
    let flags = unsafe { web_html_iframe_element_parse_sandboxing_directive(sandbox.raw_identity()) };
    iframe_core(&iframe).iframe_sandboxing_flag_set.set(flags);
}

/// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#process-the-iframe-attributes
fn process_the_iframe_attributes(
    main_thread: &mut MainThread<'_>,
    iframe: NodeRef,
    initial_insertion: InitialInsertion,
) {
    if content_navigable(iframe).is_none() {
        return;
    }

    // 1. If element's srcdoc attribute is specified:
    if attribute_in_no_namespace(as_element(main_thread, iframe), ak::fly_string_raw!("srcdoc")).is_some() {
        let navigate_to_the_srcdoc_resource = |main_thread: &mut MainThread<'_>, iframe: NodeRef| {
            // 3. Navigate to the srcdoc resource: Navigate an iframe or frame given element, about:srcdoc, the empty
            //    string, and the value of element's srcdoc attribute.
            let srcdoc = attribute_in_no_namespace(as_element(main_thread, iframe), ak::fly_string_raw!("srcdoc"))
                .map(|srcdoc| srcdoc.to_utf16_string());
            navigate_an_iframe_or_frame(
                main_thread,
                iframe,
                &basic_parse("about:srcdoc", BasicParseOptions::new()).expect("about:srcdoc is a valid URL"),
                referrer_policy_attribute_state(None),
                srcdoc.as_ref(),
                InitialInsertion::No,
            );

            // FIXME: The resulting Document must be considered an iframe srcdoc document.
        };

        // 1. Set element's current navigation was lazy loaded boolean to false.
        set_current_navigation_was_lazy_loaded(main_thread, iframe, false);

        // 2. If the will lazy load element steps given element return true:
        if will_lazy_load(main_thread, iframe) {
            // 1. Set element's lazy load resumption steps to the rest of this algorithm starting with the step labeled
            //    navigate to the srcdoc resource.
            set_lazy_load_resumption_steps(iframe, Box::new(navigate_to_the_srcdoc_resource));

            // 2. Set element's current navigation was lazy loaded boolean to true.
            set_current_navigation_was_lazy_loaded(main_thread, iframe, true);

            // 3. Start intersection-observing a lazy loading element for element.
            start_intersection_observing(main_thread, iframe);

            // 4. Return.
            return;
        }

        navigate_to_the_srcdoc_resource(main_thread, iframe);
    }
    // 2. Otherwise:
    else {
        // 1. Let url be the result of running the shared attribute processing steps for iframe and frame elements given
        //    element and initialInsertion.
        let url = shared_attribute_processing_steps(main_thread, iframe, initial_insertion);

        // 2. If url is null, then return.
        let Some(url) = url else {
            return;
        };

        // 3. If url matches about:blank and initialInsertion is true:
        if url_matches_about_blank(&url) && initial_insertion == InitialInsertion::Yes {
            // 1. Run the iframe load event steps given element.
            run_iframe_load_event_steps(main_thread, iframe);

            // 2. Return.
            return;
        }

        // 4. Let referrerPolicy be the current state of element's referrerpolicy content attribute.
        let referrer_policy = referrer_policy_attribute_state(
            attribute_in_no_namespace(as_element(main_thread, iframe), ak::fly_string_raw!("referrerpolicy"))
                .map(|value| value.units()),
        );

        let navigate = move |main_thread: &mut MainThread<'_>, iframe: NodeRef| {
            // 7. Navigate: Navigate an iframe or frame given element, url, referrerPolicy, null, and initialInsertion.
            navigate_an_iframe_or_frame(main_thread, iframe, &url, referrer_policy, None, initial_insertion);
        };

        // 5. Set element's current navigation was lazy loaded boolean to false.
        set_current_navigation_was_lazy_loaded(main_thread, iframe, false);

        // 6. If the will lazy load element steps given element return true:
        if will_lazy_load(main_thread, iframe) {
            // 1. Set element's lazy load resumption steps to the rest of this algorithm starting with the step labeled
            //    navigate.
            set_lazy_load_resumption_steps(iframe, Box::new(navigate));

            // 2. Set element's current navigation was lazy loaded boolean to true.
            set_current_navigation_was_lazy_loaded(main_thread, iframe, true);

            // 3. Start intersection-observing a lazy loading element for element.
            start_intersection_observing(main_thread, iframe);

            // 4. Return.
            return;
        }

        navigate(main_thread, iframe);
    }
}

/// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#current-navigation-was-lazy-loaded
fn set_current_navigation_was_lazy_loaded(main_thread: &mut MainThread<'_>, iframe: NodeRef, value: bool) {
    // An iframe element whose current navigation was lazy loaded boolean is false potentially delays the load event.
    set_potentially_delays_the_load_event(main_thread, iframe, !value);
}

/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#will-lazy-load-element-steps
fn will_lazy_load(main_thread: &mut MainThread<'_>, iframe: NodeRef) -> bool {
    // 1. If scripting is disabled for element, then return false.
    // NOTE: This is an anti-tracking measure, because if a user agent supported lazy loading when scripting is
    //       disabled, it would still be possible for a site to track a user's approximate scroll position throughout a
    //       session, by strategically placing images in a page's markup such that a server can track how many images
    //       are requested and when.
    if hooks::scripting_is_disabled(main_thread, iframe) {
        return false;
    }

    // 2. If element's lazy loading attribute is in the Lazy state, then return true.
    // 3. Return false.
    is_lazy(attribute(as_element(main_thread, iframe), ak::fly_string_raw!("loading")).map(|value| value.units()))
}

fn set_lazy_load_resumption_steps(iframe: NodeRef, steps: LazyLoadResumptionSteps) {
    iframe_core(&iframe).lazy_load_resumption_steps.replace(Some(steps));
}

/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#start-intersection-observing-a-lazy-loading-element
fn start_intersection_observing(_: &mut MainThread<'_>, iframe: NodeRef) {
    // SAFETY: The element is live.
    unsafe { web_html_iframe_element_start_intersection_observing(iframe) };
}

/// Stops intersection-observing `iframe` as a lazy loading element, and returns its lazy load resumption steps, which
/// are null from then on.
/// NB: Only an iframe that has lazy load resumption steps is intersection-observed. One without a src never started
///     lazy loading, and its document can have no lazy load intersection observer to stop.
fn take_lazy_load_resumption_steps(_: &mut MainThread<'_>, iframe: NodeRef) -> Option<LazyLoadResumptionSteps> {
    let resumption_steps = iframe_core(&iframe).lazy_load_resumption_steps.take()?;
    // SAFETY: The element is live.
    unsafe { web_html_iframe_element_stop_intersection_observing(iframe) };
    Some(resumption_steps)
}

fn stop_lazy_loading(main_thread: &mut MainThread<'_>, iframe: NodeRef) {
    take_lazy_load_resumption_steps(main_thread, iframe);
}

fn resume_lazy_loading(main_thread: &mut MainThread<'_>, iframe: NodeRef) {
    if let Some(resumption_steps) = take_lazy_load_resumption_steps(main_thread, iframe) {
        resumption_steps(main_thread, iframe);
    }
}

pub(super) fn set_pending_resource_timing_start_time(iframe: NodeRef, start_time: f64) {
    iframe_core(&iframe)
        .pending_resource_timing_start_time
        .set(Some(start_time));
}

pub(super) fn set_pending_resource_timing_url(iframe: NodeRef, url: Url) {
    iframe_core(&iframe).pending_resource_timing_url.replace(Some(url));
}

pub(super) fn set_pending_resource_timing_navigation_id(iframe: NodeRef, navigation_id: ak::Utf16String) {
    iframe_core(&iframe)
        .pending_resource_timing_navigation_id
        .replace(Some(navigation_id));
}

/// The coarsened shared current time, given the relevant settings object of `iframe`.
pub(super) fn coarsened_shared_current_time(_: &mut MainThread<'_>, iframe: NodeRef) -> f64 {
    // SAFETY: The element is live.
    unsafe { web_html_iframe_element_coarsened_shared_current_time(iframe) }
}

pub(super) fn generate_a_navigation_id(_: &mut MainThread<'_>) -> ak::Utf16String {
    // SAFETY: C++ passes a reference to the string to this.
    unsafe { ak::Utf16String::from_raw_owned(web_html_iframe_element_generate_a_navigation_id()) }
}

/// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#iframe-load-event-steps
fn run_iframe_load_event_steps(main_thread: &mut MainThread<'_>, iframe: NodeRef) {
    // 1. Assert: element's content navigable is not null.
    // AD-HOC: The steps run from a queued task, and the iframe can be removed from its document before the task runs,
    //         which destroys its content navigable. There is no load event to fire then.
    if content_navigable(iframe).is_none() {
        return;
    }

    // 2. Let childDocument be element's content navigable's active document.
    // NB: A document hosted by another process can't be opened from this one, so it is never muted.
    let child_document = active_document_of_content_navigable(iframe);

    // AD-HOC: The iframe load event is queued by the child document's completely-finish-loading steps, but the parent's
    //         load event must continue to wait while anything in the child document (including a replacement parser
    //         created by document.open()) delays that document's load event. The task may already be queued when a
    //         descendant is reopened, so check again when the task runs and try again after the child unblocks.
    // NB: The steps for a navigable hosted by another process run once its replicated state says its document is
    //     completely loaded, which is after anything delaying that document's load event.
    // SAFETY: The document is live.
    if child_document
        .is_some_and(|document| unsafe { web_html_iframe_element_document_delays_the_load_event(document) })
    {
        // SAFETY: The element is live.
        unsafe { web_html_iframe_element_queue_load_event_steps_task(iframe) };
        return;
    }

    // 3. If childDocument has its mute iframe load flag set, then return.
    if child_document.is_some_and(|document| document.document_core().has_open_flag(DOCUMENT_OPEN_MUTE_IFRAME_LOAD)) {
        return;
    }

    // 4. If element's pending resource-timing start time is not null:
    let core = iframe_core(&iframe);
    if let Some(start_time) = core.pending_resource_timing_start_time.get() {
        // 1. Assert: element's pending resource-timing URL is not null.
        let url = core
            .pending_resource_timing_url
            .borrow()
            .as_ref()
            .map(RustUrl::from_url)
            .expect("an iframe with a pending resource-timing start time has a pending resource-timing URL");

        // 2. Let global be element's node document's relevant global object.
        // 3. Let fallbackTimingInfo be a new fetch timing info whose start time is element's pending resource-timing
        //    start time and whose response end time is the current high resolution time given global.
        // 4. Mark resource timing given fallbackTimingInfo, the result of parsing element's pending resource-timing
        //    URL, "iframe", global, the empty string, a new response body info, and 0.
        // SAFETY: The element is live, and the URL lives for the call.
        unsafe { web_html_iframe_element_mark_resource_timing(iframe, start_time, (&raw const url).cast()) };

        // 5. Set element's pending resource-timing start time to null.
        core.pending_resource_timing_start_time.set(None);

        // 6. Set element's pending resource-timing URL to null.
        core.pending_resource_timing_url.replace(None);
        core.pending_resource_timing_navigation_id.replace(None);
    }

    // 5. Set childDocument's iframe load in progress flag.
    if let Some(child_document) = child_document {
        child_document
            .document_core()
            .set_open_flag(DOCUMENT_OPEN_IFRAME_LOAD_IN_PROGRESS, true);
    }

    // 6. Fire an event named load at element.
    fire_an_event(main_thread, iframe, LOAD, 0);

    // 7. Unset childDocument's iframe load in progress flag.
    if let Some(child_document) = child_document {
        child_document
            .document_core()
            .set_open_flag(DOCUMENT_OPEN_IFRAME_LOAD_IN_PROGRESS, false);
    }
}

/// Can run script.
///
/// # Safety
///
/// `iframe` must be a live iframe element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_iframe_element_run_load_event_steps(iframe: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, iframe) = unsafe { main_thread_and_node(iframe) };
    run_iframe_load_event_steps(&mut main_thread, iframe);
}

/// # Safety
///
/// As for [`rust_html_iframe_element_run_load_event_steps`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_iframe_element_will_lazy_load(iframe: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, iframe) = unsafe { main_thread_and_node(iframe) };
    will_lazy_load(&mut main_thread, iframe)
}

/// Stops intersection-observing `iframe` as a lazy loading element, and sets its lazy load resumption steps to null.
///
/// # Safety
///
/// As for [`rust_html_iframe_element_run_load_event_steps`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_iframe_element_stop_lazy_loading(iframe: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, iframe) = unsafe { main_thread_and_node(iframe) };
    stop_lazy_loading(&mut main_thread, iframe);
}

/// Stops intersection-observing `iframe` as a lazy loading element, sets its lazy load resumption steps to null, and
/// invokes them if it had some.
///
/// # Safety
///
/// As for [`rust_html_iframe_element_run_load_event_steps`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_iframe_element_resume_lazy_loading(iframe: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, iframe) = unsafe { main_thread_and_node(iframe) };
    resume_lazy_loading(&mut main_thread, iframe);
}

/// The HTML::SandboxingFlagSet of `iframe`.
/// https://html.spec.whatwg.org/multipage/browsers.html#iframe-sandboxing-flag-set
///
/// # Safety
///
/// As for [`rust_html_iframe_element_run_load_event_steps`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_iframe_element_sandboxing_flag_set(iframe: &NodeCell) -> u32 {
    // SAFETY: Guaranteed by the caller.
    let (_, iframe) = unsafe { main_thread_and_node(iframe) };
    iframe_core(&iframe).iframe_sandboxing_flag_set.get()
}

/// https://fullscreen.spec.whatwg.org/#iframe-fullscreen-flag
///
/// # Safety
///
/// As for [`rust_html_iframe_element_run_load_event_steps`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_iframe_element_fullscreen_flag(iframe: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (_, iframe) = unsafe { main_thread_and_node(iframe) };
    iframe_fullscreen_flag(iframe)
}

/// https://fullscreen.spec.whatwg.org/#iframe-fullscreen-flag
///
/// # Safety
///
/// As for [`rust_html_iframe_element_run_load_event_steps`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_iframe_element_set_fullscreen_flag(iframe: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let (_, iframe) = unsafe { main_thread_and_node(iframe) };
    iframe_core(&iframe).iframe_fullscreen_flag.set(true);
}

/// Sets the pending resource-timing start time of `iframe` to null if it is for the navigation whose id is
/// `navigation_id`, the raw word of a string.
///
/// # Safety
///
/// As for [`rust_html_iframe_element_run_load_event_steps`], and the string must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_iframe_element_clear_pending_resource_timing_start_time(
    iframe: &NodeCell,
    navigation_id: usize,
) {
    // SAFETY: Guaranteed by the caller.
    let (_, iframe) = unsafe { main_thread_and_node(iframe) };
    // SAFETY: Guaranteed by the caller.
    let navigation_id = unsafe { BorrowedString::from_raw(navigation_id) };
    let core = iframe_core(&iframe);
    if core
        .pending_resource_timing_navigation_id
        .borrow()
        .as_ref()
        .is_some_and(|pending| units_equal(BorrowedString::of(pending).units(), navigation_id.units()))
    {
        core.pending_resource_timing_start_time.set(None);
    }
}
