/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2025, Tim Ledbetter <tim.ledbetter@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The track element, https://html.spec.whatwg.org/multipage/media.html#the-track-element

use core::ffi::c_void;
use core::ptr::NonNull;

use libgc_api::Trace;

use crate::dom::attributes::changed_attribute_value;
use crate::dom::dispatch::ERROR;
use crate::dom::dispatch::LOAD;
use crate::dom::dispatch::fire_an_event;
use crate::dom::element_objects::PayloadClass;
use crate::dom::element_objects::RustPayload;
use crate::dom::element_objects::payload_class;
use crate::dom::hooks;
use crate::dom::hooks::IsSubtreeRoot;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::node_ref::RawNodeRef;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::strings::BorrowedString;
use crate::dom::trace::WrappableMember;
use crate::stage::MainThread;

#[repr(u8)]
#[derive(Clone, Copy)]
pub enum TrackElementAttribute {
    Kind,
    Label,
    Srclang,
    Src,
    Id,
    Default,
}

unsafe extern "C" {
    // Defined in HTML/HTMLMediaElement.cpp.
    fn web_html_media_element_text_tracks(media_element: RawNodeRef) -> NonNull<c_void>;
}

#[derive(Trace)]
#[repr(C)]
pub struct TrackCore {
    /// https://html.spec.whatwg.org/multipage/media.html#dom-track-track
    text_track: WrappableMember,
}

impl RustPayload for TrackCore {
    const NAME: &'static str = "HTMLTrackElement";

    #[inline(always)]
    fn new() -> Self {
        Self {
            text_track: WrappableMember::null(),
        }
    }
}

pub(crate) static PAYLOAD: PayloadClass = payload_class::<TrackCore>();

pub(crate) fn text_track(track: NodeRef) -> NonNull<c_void> {
    assert!(track.class_id() == NodeClassId::HTMLTrackElement);
    // SAFETY: The payload of a track element is a TrackCore.
    unsafe { track.payload::<TrackCore>() }
        .text_track
        .get()
        .expect("a track element has a text track once it is created")
}

fn as_media_element(node: Option<NodeRef>) -> Option<NodeRef> {
    node.filter(|node| node.class_id().is_a(NodeClassId::HTMLMediaElement))
}

pub(crate) fn parent_is_media_element(track: NodeRef) -> bool {
    as_media_element(track.parent()).is_some()
}

fn text_tracks_of_media_element(node: Option<NodeRef>) -> Option<NonNull<c_void>> {
    // SAFETY: The node is a live media element.
    as_media_element(node).map(|media_element| unsafe { web_html_media_element_text_tracks(media_element) })
}

pub(crate) fn creation_steps(main_thread: &mut MainThread<'_>, track: NodeRef) {
    let text_track = hooks::create_text_track(main_thread, track);
    // SAFETY: The payload of a track element is a TrackCore.
    unsafe { track.payload::<TrackCore>() }.text_track.set(text_track);
}

/// https://html.spec.whatwg.org/multipage/media.html#sourcing-out-of-band-text-tracks
pub(crate) fn attribute_change_steps(
    main_thread: &mut MainThread<'_>,
    track: NodeRef,
    name: &QualifiedNameImpl,
    _old_value: Option<BorrowedString>,
    _value_changed: bool,
) {
    if name.namespace().is_some() {
        return;
    }

    let local_name = name.local_name().raw_identity();
    let attribute = if local_name == ak::fly_string_raw!("kind") {
        TrackElementAttribute::Kind
    } else if local_name == ak::fly_string_raw!("label") {
        TrackElementAttribute::Label
    } else if local_name == ak::fly_string_raw!("srclang") {
        TrackElementAttribute::Srclang
    } else if local_name == ak::fly_string_raw!("src") {
        TrackElementAttribute::Src
    } else if local_name == ak::fly_string_raw!("id") {
        TrackElementAttribute::Id
    } else if local_name == ak::fly_string_raw!("default") {
        TrackElementAttribute::Default
    } else {
        return;
    };

    let value = changed_attribute_value(main_thread, track, name, |value| value.to_utf16_string());
    let value = value.as_ref().map_or(0, |value| value.raw_identity());
    // SAFETY: The text track and the value are live for the call.
    unsafe { hooks::track_element_attribute_changed(main_thread, text_track(track), attribute, value) };
}

pub(crate) fn insertion_steps(main_thread: &mut MainThread<'_>, track: NodeRef) {
    let parent_text_tracks = text_tracks_of_media_element(track.parent());
    // SAFETY: The text track and the list are live.
    unsafe { hooks::track_element_inserted(main_thread, text_track(track), parent_text_tracks) };
}

pub(crate) fn removing_steps(
    main_thread: &mut MainThread<'_>,
    track: NodeRef,
    is_subtree_root: IsSubtreeRoot,
    old_ancestor: NodeRef,
    _old_root: NodeRef,
) {
    if is_subtree_root == IsSubtreeRoot::Yes {
        parent_changed(main_thread, track, old_ancestor);
    }
}

pub(crate) fn moving_steps(
    main_thread: &mut MainThread<'_>,
    track: NodeRef,
    is_subtree_root: IsSubtreeRoot,
    old_ancestor: NodeRef,
) {
    if is_subtree_root == IsSubtreeRoot::Yes {
        parent_changed(main_thread, track, old_ancestor);
    }
}

/// https://html.spec.whatwg.org/multipage/media.html#sourcing-out-of-band-text-tracks
fn parent_changed(main_thread: &mut MainThread<'_>, track: NodeRef, old_parent: NodeRef) {
    let old_text_tracks = text_tracks_of_media_element(Some(old_parent));
    let new_text_tracks = text_tracks_of_media_element(track.parent());
    // SAFETY: The text track and the lists are live.
    unsafe {
        hooks::track_element_parent_changed(main_thread, text_track(track), old_text_tracks, new_text_tracks);
    };
}

pub(crate) fn fire_load_or_error_event(main_thread: &mut MainThread<'_>, track: NodeRef, loaded: bool) {
    fire_an_event(main_thread, track, if loaded { LOAD } else { ERROR }, 0);
}
