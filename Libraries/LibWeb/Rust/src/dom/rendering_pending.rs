/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the rendering of a document still waits for. The log of statistics tells it, and the fonts of the document
//! hear of it.

use super::bindings::{OnMainThread, node};
use super::document::request_rendering_update;
use super::node::NodeCell;
use super::node_core::DocumentReadyState;
use super::node_ref::{NodeRef, RawNodeRef};
use crate::bindings_hooks::bindings_hooks;
use crate::css::style::document_style::has_supported_color_schemes;
use crate::dom::node_core::PageDarkness;
use crate::html::html_element::the_html_element;
use crate::html::navigable_container::node_navigable;

/// What the rendering of a document waits for, in the order the log of statistics names it.
#[repr(u8)]
#[derive(Clone, Copy)]
pub enum RenderingPendingReason {
    NeedsRenderingUpdate,
    ImageDecodes,
    FontLoads,
    StyleSheetLoads,
    ResourceFetchesInFlight,
    ScheduledAnimationFrameCallbacks,
    LoadEventDelayers,
    DocumentLoads,
}

unsafe extern "C" {
    // None of these runs script, or updates style or layout.
    fn web_dom_document_set_rendering_pending(document: RawNodeRef, reason: RenderingPendingReason, count: usize);
}

/// Tells the log of statistics, where one is kept, that `document` waits for `count` of `reason`.
pub(crate) fn set_rendering_pending(document: NodeRef, reason: RenderingPendingReason, count: usize) {
    // SAFETY: The document is live.
    unsafe { web_dom_document_set_rendering_pending(document, reason, count) };
}

/// Tells the fonts of `document` that what they wait for may have changed, other than in a rendering update.
pub(crate) fn tell_fonts_environment_changed(document: NodeRef) {
    (bindings_hooks().font_computers.did_change_environment)(document.cell());
}

/// The number of pending style sheet requests of `document` became `number`.
pub(super) fn number_of_pending_style_sheet_requests_changed(document: NodeRef, number: u32) {
    set_rendering_pending(document, RenderingPendingReason::StyleSheetLoads, number as usize);
    request_rendering_update(document);
    if number == 0 {
        tell_fonts_environment_changed(document);
    }
}

/// The current document readiness of `document` changed.
pub(crate) fn readiness_changed(document: NodeRef) {
    let core = document.document_core();
    if !has_supported_color_schemes(document)
        && !the_html_element(document).is_some_and(|html| html.core().has_layout_box())
        && node_navigable(document).is_some_and(|navigable| navigable.is_top_level_traversable())
    {
        core.page_darkness.set(PageDarkness::Unknown);
    }

    let is_loading_document = core.readiness() != DocumentReadyState::Complete;
    set_rendering_pending(
        document,
        RenderingPendingReason::DocumentLoads,
        is_loading_document.into(),
    );

    if core.readiness() != DocumentReadyState::Loading {
        request_rendering_update(document);
        if core.is_hidden() {
            tell_fonts_environment_changed(document);
        }
    }
}

/// The Window of `document` has `count` animation frame callbacks.
pub fn number_of_animation_frame_callbacks_changed(cx: impl OnMainThread, document: &NodeCell, count: usize) {
    set_rendering_pending(
        node(cx, document),
        RenderingPendingReason::ScheduledAnimationFrameCallbacks,
        count,
    );
}

/// The FontFaceSet of `document` waits for `count` fonts.
pub fn number_of_loading_fonts_changed(cx: impl OnMainThread, document: &NodeCell, count: usize) {
    set_rendering_pending(node(cx, document), RenderingPendingReason::FontLoads, count);
}

/// Whether `document` keeps its fonts pending on the environment, given if it did at its last rendering update.
pub fn fonts_are_pending_on_the_environment(cx: impl OnMainThread, document: &NodeCell, was_pending: bool) -> bool {
    let document = node(cx, document);
    let core = document.document_core();
    // NB: A request can have started since the last rendering update, and a hidden document has no rendering updates.
    if core.number_of_pending_style_sheet_requests().get() > 0 {
        return true;
    }
    if core.is_hidden() {
        return core.readiness() == DocumentReadyState::Loading;
    }
    was_pending
}
