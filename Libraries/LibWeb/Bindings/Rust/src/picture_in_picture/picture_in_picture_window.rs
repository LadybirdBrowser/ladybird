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

use crate::bindings::WebIdlResult;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::event_target::{CppEventTarget, GetTheParent};
use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::world::BrandedCallContext;
use crate::dom::element::CppElement;
use crate::dom::event::Event;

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
    video: CppElement,
    traversable: CppCell,
    #[gc(untraced)]
    size: Cell<IntSize>,
    #[gc(untraced)]
    state: Cell<State>,
}

impl Wrappable for PictureInPictureWindow {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        // NB: The relevant global object is the Window of the video's node document, if it has one.
        self.video.document().window().map(|window| window.realm())
    }

    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event_target.as_cpp_parent()
    }
}

impl GetTheParent for PictureInPictureWindow {
    fn get_the_parent(&self) -> Option<CppEventTarget> {
        None
    }
}

impl PictureInPictureWindow {
    fn create(vm: &Vm, video: CppElement, size: IntSize, traversable: CppCell) -> Ref<Self> {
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

    fn is_open(&self) -> bool {
        self.state.get() == State::Opened
    }

    fn set_size(&self, size: IntSize) {
        self.size.set(size);
    }

    /// https://w3c.github.io/picture-in-picture/#close-window-algorithm
    fn close(&self) {
        // When the close window algorithm with an instance of PictureInPictureWindow is invoked, its state is set to
        // closed.
        self.state.set(State::Closed);
    }

    fn fire_resize_event(&self) {
        let realm = self.video.relevant_settings_object().realm();
        self.event_target
            .dispatch_event(Event::create(realm, RESIZE, false, false, false));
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

/// A new Picture-in-Picture window of the video, which shows the page of the traversable.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_picture_in_picture_window_create(
    video: &LentCppCell<cpp_class::Element>,
    width: i32,
    height: i32,
    traversable: &LentCppCell<cpp_class::Cell>,
) -> *mut c_void {
    cell_into_abi(PictureInPictureWindow::create(
        video.vm(),
        CppElement::from_lent(video),
        IntSize { width, height },
        CppCell::from_lent(traversable),
    ))
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_picture_in_picture_window_video(window: &InterfaceCell) -> *mut c_void {
    window.implementation::<PictureInPictureWindow>().video.as_ptr()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_picture_in_picture_window_traversable(window: &InterfaceCell) -> *mut c_void {
    window.implementation::<PictureInPictureWindow>().traversable.as_ptr()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_picture_in_picture_window_is_open(window: &InterfaceCell) -> bool {
    window.implementation::<PictureInPictureWindow>().is_open()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_picture_in_picture_window_set_size(window: &InterfaceCell, width: i32, height: i32) {
    window
        .implementation::<PictureInPictureWindow>()
        .set_size(IntSize { width, height });
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_picture_in_picture_window_close(window: &InterfaceCell) {
    window.implementation::<PictureInPictureWindow>().close();
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_picture_in_picture_window_fire_resize_event(window: &InterfaceCell) {
    window.implementation::<PictureInPictureWindow>().fire_resize_event();
}
