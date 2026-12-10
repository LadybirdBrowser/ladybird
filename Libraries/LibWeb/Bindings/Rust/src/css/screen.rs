/*
 * Copyright (c) 2021-2022, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2025, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Screen, https://drafts.csswg.org/cssom-view-1/#screen

use core::ffi::c_void;
use core::ptr::NonNull;

use libgfx_rust::IntRect;
use libjs_rust::api::{Gc, GcRefCell, Realm, Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::event_target::{CppEventTarget, GetTheParent};
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::css::screen_orientation::ScreenOrientation;

unsafe extern "C" {
    fn web_css_screen_area(
        window: *mut c_void,
        available: bool,
        x: *mut i32,
        y: *mut i32,
        width: *mut i32,
        height: *mut i32,
    );
    fn web_css_screen_is_extended(window: *mut c_void) -> bool;
}

/// Which area of the screen an attribute reports.
#[derive(Clone, Copy)]
enum ScreenArea {
    /// https://drafts.csswg.org/cssom-view-1/#web-exposed-screen-area
    WebExposed,
    /// https://drafts.csswg.org/cssom-view-1/#web-exposed-available-screen-area
    WebExposedAvailable,
}

// The colorDepth and pixelDepth attributes should return the number of bits allocated to colors for a pixel in the
// output device, excluding the alpha channel.
const COLOR_DEPTH: u32 = 24;

// https://drafts.csswg.org/cssom-view-1/#screen
#[derive(Trace)]
pub(crate) struct Screen {
    event_target: CppEventTarget,
    realm: Gc<Realm>,
    window: CppCell,
    orientation: GcRefCell<Option<Ref<ScreenOrientation>>>,
}

impl Wrappable for Screen {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        Some(self.realm)
    }

    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event_target.as_cpp_parent()
    }
}

impl GetTheParent for Screen {
    fn get_the_parent(&self) -> Option<CppEventTarget> {
        None
    }
}

impl Screen {
    pub(crate) fn create(vm: &Vm, realm: Gc<Realm>, window: CppCell) -> Ref<Self> {
        let object = allocate(vm, |_| Screen {
            event_target: CppEventTarget::new(),
            realm,
            window,
            orientation: GcRefCell::new(None),
        });
        object.event_target.set_owner(object);
        object
    }

    fn area(&self, area: ScreenArea) -> IntRect {
        let mut rect = IntRect::default();
        // SAFETY: The window is live, and the fields of the rect are lent for the call.
        unsafe {
            web_css_screen_area(
                self.window.as_ptr(),
                matches!(area, ScreenArea::WebExposedAvailable),
                &raw mut rect.x,
                &raw mut rect.y,
                &raw mut rect.width,
                &raw mut rect.height,
            );
        }
        rect
    }

    // https://drafts.csswg.org/cssom-view-1/#dom-screen-availwidth
    pub(crate) fn avail_width(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
        // The availWidth attribute must return the width of the Web-exposed available screen area.
        Ok(self.area(ScreenArea::WebExposedAvailable).width)
    }

    // https://drafts.csswg.org/cssom-view-1/#dom-screen-availheight
    pub(crate) fn avail_height(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
        // The availHeight attribute must return the height of the Web-exposed available screen area.
        Ok(self.area(ScreenArea::WebExposedAvailable).height)
    }

    // https://drafts.csswg.org/cssom-view-1/#dom-screen-width
    pub(crate) fn width(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
        // The width attribute must return the width of the Web-exposed screen area.
        Ok(self.area(ScreenArea::WebExposed).width)
    }

    // https://drafts.csswg.org/cssom-view-1/#dom-screen-height
    pub(crate) fn height(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
        // The height attribute must return the height of the Web-exposed screen area.
        Ok(self.area(ScreenArea::WebExposed).height)
    }

    // https://drafts.csswg.org/cssom-view-1/#dom-screen-colordepth
    pub(crate) fn color_depth(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        Ok(COLOR_DEPTH)
    }

    // https://drafts.csswg.org/cssom-view-1/#dom-screen-pixeldepth
    pub(crate) fn pixel_depth(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        Ok(COLOR_DEPTH)
    }

    // Non-standard: the x of the Web-exposed available screen area.
    pub(crate) fn avail_left(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
        Ok(self.area(ScreenArea::WebExposedAvailable).x)
    }

    // Non-standard: the y of the Web-exposed available screen area.
    pub(crate) fn avail_top(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
        Ok(self.area(ScreenArea::WebExposedAvailable).y)
    }

    pub(crate) fn orientation(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<ScreenOrientation>> {
        if let Some(orientation) = *self.orientation.borrow() {
            return Ok(orientation);
        }
        let orientation = ScreenOrientation::create(cx.vm(), self.realm);
        *self.orientation.borrow_mut(cx.vm()) = Some(orientation);
        Ok(orientation)
    }

    // https://w3c.github.io/window-management/#dom-screen-isextended
    pub(crate) fn is_extended(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        // SAFETY: The window is live.
        Ok(unsafe { web_css_screen_is_extended(self.window.as_ptr()) })
    }
}
