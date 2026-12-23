/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLTrackElement that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/media.html#htmltrackelement

use libweb_rust::dom::bindings as dom_bindings;

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{Ref, cell_from_abi};
use crate::bindings::world::BrandedCallContext;
use crate::html::text_track::{ReadinessState, TextTrack};

/// The text track of a track element, which the element keeps alive.
fn text_track(this: &DomNode, cx: &BrandedCallContext<'_>) -> Ref<TextTrack> {
    let text_track = dom_bindings::track_element_text_track(cx, this.cell());
    // SAFETY: The element keeps its text track, a cell of an interface implemented in Rust, alive.
    unsafe { cell_from_abi(text_track.as_ptr()) }
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-track-readystate
pub(crate) fn ready_state(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<u16> {
    // The readyState attribute must return the numeric value corresponding to the text track readiness state of the
    // track element's text track, as defined by the following list:
    // NONE (numeric value 0)
    //    The text track not loaded state.
    // LOADING (numeric value 1)
    //    The text track loading state.
    // LOADED (numeric value 2)
    //    The text track loaded state.
    // ERROR (numeric value 3)
    //    The text track failed to load state.
    Ok(match text_track(this, cx).readiness_state() {
        ReadinessState::NotLoaded => 0,
        ReadinessState::Loading => 1,
        ReadinessState::Loaded => 2,
        ReadinessState::FailedToLoad => 3,
    })
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-track-track
pub(crate) fn track(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<TextTrack>> {
    // The track getter steps are to return this's text track.
    Ok(text_track(this, cx))
}
