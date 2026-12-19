/*
 * Copyright (c) 2018-2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023, Sam Atkins <atkinssj@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the img and iframe elements share to load lazily,
//! https://html.spec.whatwg.org/multipage/urls-and-fetching.html#lazy-loading-attributes

use ak::Utf16StringUnits;

use super::presentational_hints::attribute;
use super::{iframe, image};
use crate::dom::element::as_element;
use crate::dom::hooks;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::{NodeRef, RawNodeRef};
use crate::stage::{MainThread, OnMainThread};

unsafe extern "C" {
    /// `element` must be an img or iframe element whose node document is `document`.
    fn web_dom_document_start_intersection_observing_a_lazy_loading_element(document: RawNodeRef, element: RawNodeRef);
    /// `document` must have a lazy load intersection observer.
    fn web_dom_document_stop_intersection_observing_a_lazy_loading_element(document: RawNodeRef, element: RawNodeRef);
}

/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#lazy-loading-attributes
pub(super) fn is_lazy(value: Option<Utf16StringUnits<'_>>) -> bool {
    value.is_some_and(|value| value.eq_ignore_ascii_case("lazy"))
}

/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#will-lazy-load-element-steps
pub(super) fn will_lazy_load_element(main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
    // 1. If scripting is disabled for element, then return false.
    // NOTE: This is an anti-tracking measure, because if a user agent supported lazy loading when scripting is
    //       disabled, it would still be possible for a site to track a user's approximate scroll position throughout a
    //       session, by strategically placing images in a page's markup such that a server can track how many images
    //       are requested and when.
    if hooks::scripting_is_disabled(main_thread, element) {
        return false;
    }

    // 2. If element's lazy loading attribute is in the Lazy state, then return true.
    // 3. Return false.
    is_lazy(attribute(as_element(main_thread, element), ak::fly_string_raw!("loading")).map(|value| value.units()))
}

/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#start-intersection-observing-a-lazy-loading-element
pub(super) fn start_intersection_observing_a_lazy_loading_element(_: &mut MainThread<'_>, element: NodeRef) {
    // SAFETY: The element and its node document are live.
    unsafe { web_dom_document_start_intersection_observing_a_lazy_loading_element(element.document(), element) };
}

/// `document` is the node document that `element` had as it started being observed.
/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#stop-intersection-observing-a-lazy-loading-element
pub(super) fn stop_intersection_observing_a_lazy_loading_element(
    _: &mut MainThread<'_>,
    document: NodeRef,
    element: NodeRef,
) {
    // SAFETY: The document and the element are live.
    unsafe { web_dom_document_stop_intersection_observing_a_lazy_loading_element(document, element) };
}

/// The steps that the callback of the lazy load intersection observer of `document` runs for each entry. Can run script.
/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#lazy-load-intersection-observer
///
/// # Safety
///
/// `document` and `target` must be live, and `target` must be an img or iframe element.
pub unsafe fn process_lazy_load_intersection_observer_entry(
    cx: impl OnMainThread,
    document: &NodeCell,
    target: &NodeCell,
    is_intersecting: bool,
) {
    let main_thread = &mut MainThread::of(cx);
    // SAFETY: Guaranteed by the caller.
    let (document, target) = unsafe {
        (
            NodeRef::from_cell(document, main_thread),
            NodeRef::from_cell(target, main_thread),
        )
    };
    let is_iframe = target.class_id() == NodeClassId::HTMLIFrameElement;

    // 1. Let resumptionSteps be null.
    // 2. If entry.isIntersecting is true, then set resumptionSteps to entry.target's lazy load resumption steps.
    let has_resumption_steps = is_intersecting
        && if is_iframe {
            iframe::has_lazy_load_resumption_steps(target)
        } else {
            image::has_lazy_load_resumption_steps(target)
        };

    // FIXME: 3. Let posterResumptionSteps be null.
    // FIXME: 4. If entry.isIntersecting is true and entry.target is a video element, then set posterResumptionSteps to
    //           the video element's poster lazy load resumption steps.

    // 5. If resumptionSteps is null and posterResumptionSteps is null, then continue.
    if !has_resumption_steps {
        return;
    }

    // 6. Stop intersection-observing a lazy loading element for entry.target.
    stop_intersection_observing_a_lazy_loading_element(main_thread, document, target);

    // 7. If resumptionSteps is not null:
    //    1. Set entry.target's lazy load resumption steps to null.
    //    2. Invoke resumptionSteps.
    if is_iframe {
        iframe::invoke_lazy_load_resumption_steps(main_thread, target);
    } else {
        image::resume_lazy_loading(main_thread, target);
    }

    // FIXME: 8. If posterResumptionSteps is not null:
    //           1. Set the video element's poster lazy load resumption steps to null.
    //           2. Invoke posterResumptionSteps.
}
