/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The media elements of the documents of a page, whether they are in a document tree or not.

use core::cell::RefCell;
use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{MarkedVec, Trace, Vm};
use libweb_rust::dom::bindings::{self as dom_bindings, MediaFlag};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_class::NodeClassId;
use libweb_rust::dom::node_directory::{live_node_from_unique_id, unique_id_of};

use super::state::{PageState, PageStateRef};
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::on_main_thread;
use crate::dom::document::{CppDocument, document_of};
use crate::html::timers::document_audio_play_state_changed;
use crate::media_session::active_media_session;

/// The unique IDs of the elements, which this does not keep alive.
#[derive(Default, Trace)]
pub(super) struct MediaElements(#[gc(untraced)] RefCell<Vec<i64>>);

impl PageState {
    /// The media elements of the documents of the page that the predicate holds for.
    fn media_elements_where<'vm>(&self, vm: &'vm Vm, predicate: impl Fn(&NodeCell) -> bool) -> MarkedVec<'vm, DomNode> {
        let elements = MarkedVec::new(vm);
        for &id in &*self.media_elements.0.borrow() {
            if let Some(element) = live_node_from_unique_id(on_main_thread(vm), id)
                && predicate(element.cell())
            {
                elements.push(DomNode::from(element));
            }
        }
        elements
    }

    fn all_media_elements<'vm>(&self, vm: &'vm Vm) -> MarkedVec<'vm, DomNode> {
        self.media_elements_where(vm, |_| true)
    }

    pub(crate) fn media_elements_of<'vm>(vm: &'vm Vm, document: &CppDocument) -> MarkedVec<'vm, DomNode> {
        Self::of_document(document)
            .media_elements_where(vm, |element| document_of(vm, element).as_ptr() == document.as_ptr())
    }

    fn register_media_element(&self, vm: &Vm, element: &NodeCell) {
        self.media_elements
            .0
            .borrow_mut()
            .push(unique_id_of(on_main_thread(vm), element));
    }

    fn unregister_media_element(&self, element_id: i64) {
        self.media_elements.0.borrow_mut().retain(|&id| id != element_id);
    }
}

pub(crate) fn media_element_created(element: &NodeCell) {
    let vm = Vm::of_this_thread();
    PageState::of_document(&document_of(vm, element)).register_media_element(vm, element);
}

pub(crate) fn media_element_finalized(element: &NodeCell) {
    let vm = Vm::of_this_thread();
    let page = PageState::of_document(&document_of(vm, element));
    let element_id = unique_id_of(on_main_thread(vm), element);
    page.unregister_media_element(element_id);
    active_media_session::media_element_finalized(page, vm, element_id);
}

pub(crate) fn media_element_adopted(element: &NodeCell, old_document: &NodeCell) {
    let vm = Vm::of_this_thread();
    let (document, old_document) = (document_of(vm, element), document_of(vm, old_document));
    let (page, old_page) = (PageState::of_document(&document), PageState::of_document(&old_document));
    if page != old_page {
        old_page.unregister_media_element(unique_id_of(on_main_thread(vm), element));
        page.register_media_element(vm, element);
    }

    active_media_session::media_element_left_page(old_page, vm, element);
    active_media_session::media_element_may_have_become_audible(vm, element);

    // An element playing audio takes the timer exemption it earns its document along with it.
    if dom_bindings::media_flag(on_main_thread(vm), element, MediaFlag::IsPlayingAudio) {
        document_audio_play_state_changed(vm, &old_document);
        document_audio_play_state_changed(vm, &document);
    }
}

/// The element counts as playing audio now, or no longer does.
pub(crate) fn media_element_audio_play_state_changed(element: &NodeCell) {
    let vm = Vm::of_this_thread();
    active_media_session::media_element_may_have_become_audible(vm, element);
    document_audio_play_state_changed(vm, &document_of(vm, element));
}

pub(crate) fn document_is_playing_audio(vm: &Vm, document: &CppDocument) -> bool {
    PageState::media_elements_of(vm, document)
        .values()
        .iter()
        .any(|element| dom_bindings::media_flag(on_main_thread(vm), element.cell(), MediaFlag::IsPlayingAudio))
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_document_is_playing_audio(document: &LentCppCell<cpp_class::Document>) -> bool {
    document_is_playing_audio(document.vm(), &CppDocument::from_lent(document))
}

fn for_each_video_element(document: &LentCppCell<cpp_class::Document>, steps: impl Fn(&NodeCell)) {
    let elements = PageState::media_elements_of(document.vm(), &CppDocument::from_lent(document));
    for element in elements.values().iter() {
        if element.class_id() == NodeClassId::HTMLVideoElement {
            steps(element.cell());
        }
    }
}

/// https://wicg.github.io/video-rvfc/#run-the-video-frame-request-callbacks
#[unsafe(no_mangle)]
pub extern "C" fn web_html_document_run_the_video_frame_request_callbacks(
    document: &LentCppCell<cpp_class::Document>,
    now: f64,
) {
    for_each_video_element(document, |element| {
        dom_bindings::run_the_video_frame_request_callbacks(on_main_thread(document.vm()), element, now);
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_document_release_video_frames_held_for_callbacks(
    document: &LentCppCell<cpp_class::Document>,
) {
    for_each_video_element(document, |element| {
        dom_bindings::release_video_frame_held_for_callbacks(on_main_thread(document.vm()), element);
    });
}

/// Decides for each media element of the page whether its video sink ticks, now that the given documents are laid out.
#[unsafe(no_mangle)]
pub extern "C" fn web_page_sync_video_sink_ticking(
    page: PageStateRef,
    laid_out_documents: ak::Span<'_, NonNull<c_void>>,
) {
    let vm = Vm::of_this_thread();
    for element in page.all_media_elements(vm).values().iter() {
        let document = document_of(vm, element.cell()).as_ptr();
        let document_was_laid_out = laid_out_documents
            .as_slice()
            .iter()
            .any(|laid_out| laid_out.as_ptr() == document);
        dom_bindings::sync_video_sink_ticking(on_main_thread(vm), element.cell(), document_was_laid_out);
    }
}

/// Has the Compositor show the video sinks of the media elements of the page, as one that replaces a lost one.
#[unsafe(no_mangle)]
pub extern "C" fn web_page_register_video_sinks(page: PageStateRef) {
    let vm = Vm::of_this_thread();
    for element in page.all_media_elements(vm).values().iter() {
        dom_bindings::register_video_sink(on_main_thread(vm), element.cell());
    }
}

/// Takes the video sinks of the media elements of the page off the Compositor, which is lost.
#[unsafe(no_mangle)]
pub extern "C" fn web_page_unregister_video_sinks(page: PageStateRef) {
    let vm = Vm::of_this_thread();
    for element in page.all_media_elements(vm).values().iter() {
        dom_bindings::unregister_video_sink(on_main_thread(vm), element.cell());
    }
}
