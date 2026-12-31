/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! PictureInPictureWindow, https://w3c.github.io/picture-in-picture/#interface-picture-in-picture-window

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use libgfx_rust::IntSize;
use libjs_rust::api::{Gc, Realm, Trace, Vm};
use libweb_rust::dom::bindings as dom_bindings;

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::event_target::CppEventTarget;
use crate::bindings::interface::{Ref, Wrappable, allocate, interface_cell};
use crate::bindings::world::BrandedCallContext;
use crate::dom::document::document_of;
use crate::dom::event::Event;
use crate::html::navigable::CppNavigable;

const RESIZE: &str = "resize";

#[derive(Clone, Copy, Eq, PartialEq)]
enum State {
    Opened,
    Closed,
}

// https://w3c.github.io/picture-in-picture/#interface-picture-in-picture-window
#[derive(Trace)]
pub(crate) struct PictureInPictureWindow {
    event_target: CppEventTarget,
    video: DomNode,
    traversable: CppNavigable,
    #[gc(untraced)]
    size: Cell<IntSize>,
    #[gc(untraced)]
    state: Cell<State>,
}

impl Wrappable for PictureInPictureWindow {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        // NB: The relevant global object is the Window of the video's node document, if it has one.
        document_of(Vm::of_this_thread(), self.video.cell())
            .window()
            .map(|window| window.realm())
    }

    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event_target.as_cpp_parent()
    }
}

impl PictureInPictureWindow {
    pub(super) fn create(vm: &Vm, video: DomNode, size: IntSize, traversable: CppNavigable) -> Ref<Self> {
        // When instantiated, an instance of PictureInPictureWindow has its state set to opened.
        let object = allocate(vm, |_| PictureInPictureWindow {
            event_target: CppEventTarget::new(),
            video,
            traversable,
            size: Cell::new(size),
            state: Cell::new(State::Opened),
        });
        object.event_target.set_owner(object);
        object
    }

    pub(super) fn video(&self) -> DomNode {
        self.video
    }

    /// The traversable of the page that the window shows.
    pub(super) fn traversable(&self) -> &CppNavigable {
        &self.traversable
    }

    pub(super) fn is_open(&self) -> bool {
        self.state.get() == State::Opened
    }

    pub(super) fn set_size(&self, size: IntSize) {
        self.size.set(size);
    }

    /// https://w3c.github.io/picture-in-picture/#close-window-algorithm
    pub(super) fn close(&self) {
        // When the close window algorithm with an instance of PictureInPictureWindow is invoked, its state is set to
        // closed.
        self.state.set(State::Closed);
    }

    pub(super) fn fire_resize_event(&self) {
        self.event_target
            .dispatch_event(Event::create(RESIZE, false, false, false));
    }

    /// https://w3c.github.io/picture-in-picture/#dom-pictureinpicturewindow-width
    pub(crate) fn width(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
        // The width attribute MUST return the width in CSS pixels of the Picture-in-Picture window associated with
        // pictureInPictureElement if the state is opened. Otherwise, it MUST return 0.
        Ok(if self.is_open() { self.size.get().width } else { 0 })
    }

    /// https://w3c.github.io/picture-in-picture/#dom-pictureinpicturewindow-height
    pub(crate) fn height(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
        // The height attribute MUST return the height in CSS pixels of the Picture-in-Picture window associated with
        // pictureInPictureElement if the state is opened. Otherwise, it MUST return 0.
        Ok(if self.is_open() { self.size.get().height } else { 0 })
    }
}

/// The Picture-in-Picture window associated with the video element, if any.
pub(crate) fn window_of_video(video: &DomNode) -> Option<Ref<PictureInPictureWindow>> {
    let window = dom_bindings::video_picture_in_picture_window(video.on_main_thread(), video.cell())?;
    Some(interface_cell(&window).object())
}
