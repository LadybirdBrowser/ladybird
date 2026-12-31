/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the context menu of a media element shows and does.

use ak::Utf16String;
use core::cell::Cell;

use libjs_rust::api::{Trace, Vm};
use libweb_rust::dom::bindings::{self as dom_bindings, MediaFlag, MediaNumber, MediaSteps};
use libweb_rust::dom::fullscreen;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_class::NodeClassId;
use libweb_rust::dom::node_directory::{live_node_from_unique_id, unique_id_of};

use super::state::{PageState, PageStateRef};
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{realm_of_node_document, with_temporary_execution_context};
use crate::bindings::world::on_main_thread;
use crate::dom::document::document_of;
use crate::html::html_video_element::{can_enter_picture_in_picture, request_picture_in_picture_from_user_agent};
use crate::picture_in_picture::picture_in_picture_controller::exit_picture_in_picture_without_promise;

/// The unique ID of the element whose context menu the page last asked for, if any.
#[derive(Default, Trace)]
pub(super) struct MediaContextMenu(#[gc(untraced)] Cell<Option<i64>>);

/// What a context menu shows of its element, as MediaContextMenuABI in Page/PageState.h.
#[repr(C)]
pub struct MediaContextMenuState {
    is_video: bool,
    is_playing: bool,
    is_muted: bool,
    has_user_agent_controls: bool,
    is_looping: bool,
    is_showing_statistics: bool,
    is_fullscreen: bool,
    is_picture_in_picture: bool,
    can_enter_picture_in_picture: bool,
    ignores_playback_rate: bool,
    playback_rate: f64,
}

/// Web::MediaContextMenuAction.
#[repr(u8)]
#[derive(Clone, Copy)]
#[cfg_attr(web_idl_bindings, expect(dead_code, reason = "only C++ passes most of them"))]
#[expect(clippy::enum_variant_names, reason = "the variants are named as in C++")]
pub enum MediaContextMenuAction {
    TogglePlay,
    ToggleMute,
    ToggleControls,
    ToggleLoop,
    ToggleStatistics,
    TogglePictureInPicture,
    ToggleFullscreen,
}

fn is_picture_in_picture_element(element: DomNode) -> bool {
    dom_bindings::picture_in_picture_element_of_document(element.on_main_thread(), element.cell()).map(DomNode::from)
        == Some(element)
}

fn has_media_flag(element: DomNode, flag: MediaFlag) -> bool {
    dom_bindings::media_flag(element.on_main_thread(), element.cell(), flag)
}

/// The page asks for the context menu of the media element, whose state this answers.
#[unsafe(no_mangle)]
pub extern "C" fn web_page_open_media_context_menu(element: &NodeCell) -> MediaContextMenuState {
    let vm = Vm::of_this_thread();
    let cx = || on_main_thread(vm);
    PageState::of_document(&document_of(vm, element))
        .media_context_menu
        .0
        .set(Some(unique_id_of(cx(), element)));

    let element = DomNode::from(element);
    let has_attribute = |name: &[u8]| dom_bindings::has_attribute(cx(), element.cell(), &Utf16String::from_ascii(name));
    let is_video = element.class_id() == NodeClassId::HTMLVideoElement;
    MediaContextMenuState {
        is_video,
        is_playing: dom_bindings::media_is_potentially_playing(cx(), element.cell()),
        is_muted: has_media_flag(element, MediaFlag::Muted),
        has_user_agent_controls: has_attribute(b"controls"),
        is_looping: has_attribute(b"loop"),
        is_showing_statistics: has_media_flag(element, MediaFlag::ShowsStatistics),
        is_fullscreen: is_video && fullscreen::is_fullscreen(cx(), element.cell()),
        is_picture_in_picture: is_picture_in_picture_element(element),
        can_enter_picture_in_picture: is_video && can_enter_picture_in_picture(vm, &element),
        ignores_playback_rate: dom_bindings::media_plays_a_media_stream(cx(), element.cell()),
        playback_rate: dom_bindings::media_number(cx(), element.cell(), MediaNumber::PlaybackRate),
    }
}

impl PageState {
    /// The media element whose context menu the page last asked for, if it is still around.
    fn media_context_menu_element(&self, vm: &Vm) -> Option<DomNode> {
        live_node_from_unique_id(on_main_thread(vm), self.media_context_menu.0.get()?).map(DomNode::from)
    }
}

pub(crate) fn run_media_context_menu_action(page: PageStateRef, vm: &Vm, action: MediaContextMenuAction) {
    let Some(element) = page.media_context_menu_element(vm) else {
        return;
    };
    // AD-HOC: An execution context is required for Promise creation hooks.
    with_temporary_execution_context(realm_of_node_document(element.cell()), || {
        run_action(vm, element, action);
    });
}

fn run_action(vm: &Vm, element: DomNode, action: MediaContextMenuAction) {
    let cx = || on_main_thread(vm);
    let run = |steps, value| {
        dom_bindings::media_steps(cx(), element.cell(), steps, value);
    };
    let toggle_attribute = |name: &[u8]| {
        dom_bindings::toggle_attribute(cx(), element.cell(), &Utf16String::from_ascii(name), None);
    };
    match action {
        MediaContextMenuAction::TogglePlay => {
            if dom_bindings::media_is_potentially_playing(cx(), element.cell()) {
                run(MediaSteps::Pause, 0.0);
            } else {
                run(MediaSteps::InternalPlaySteps, 0.0);
            }
        }
        MediaContextMenuAction::ToggleMute => {
            let muted = !has_media_flag(element, MediaFlag::Muted);
            run(MediaSteps::SetMuted, f64::from(u8::from(muted)));
        }
        MediaContextMenuAction::ToggleControls => toggle_attribute(b"controls"),
        MediaContextMenuAction::ToggleLoop => toggle_attribute(b"loop"),
        MediaContextMenuAction::ToggleStatistics => {
            if element.class_id() == NodeClassId::HTMLVideoElement {
                let shows = !has_media_flag(element, MediaFlag::ShowsStatistics);
                dom_bindings::set_shows_media_statistics(cx(), element.cell(), shows);
            }
        }
        MediaContextMenuAction::TogglePictureInPicture => {
            if is_picture_in_picture_element(element) {
                exit_picture_in_picture_without_promise(document_of(vm, element.cell()).cell());
            } else if element.class_id() == NodeClassId::HTMLVideoElement {
                // The request is the page's own, so a page that has changed since the menu opened can still reject it.
                request_picture_in_picture_from_user_agent(vm, &element);
            }
        }
        MediaContextMenuAction::ToggleFullscreen => fullscreen::toggle_fullscreen_of(cx(), element.cell()),
    }
}

pub(crate) fn set_media_context_menu_playback_rate(page: PageStateRef, vm: &Vm, playback_rate: f64) {
    if let Some(element) = page.media_context_menu_element(vm) {
        // NB: The rate stays as it is if it is not supported.
        dom_bindings::media_steps(
            on_main_thread(vm),
            element.cell(),
            MediaSteps::SetPlaybackRate,
            playback_rate,
        );
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn web_page_run_media_context_menu_action(page: PageStateRef, action: MediaContextMenuAction) {
    run_media_context_menu_action(page, Vm::of_this_thread(), action);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_page_set_media_context_menu_playback_rate(page: PageStateRef, playback_rate: f64) {
    set_media_context_menu_playback_rate(page, Vm::of_this_thread(), playback_rate);
}
