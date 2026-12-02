/*
 * Copyright (c) 2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! ResizeObserverEntry, https://drafts.csswg.org/resize-observer-1/#resize-observer-entry-interface

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{MarkedVec, Trace, Vm};

use super::resize_observation::RawSize;
use super::resize_observer_size::ResizeObserverSize;
use crate::bindings::conversions::CppInterface;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::dom_node::wrap_wrappable;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::{CallContext, WebIdlResult};
use crate::geometry::dom_rect_read_only::DOMRectReadOnly;

unsafe extern "C" {
    /// What creating and populating a ResizeObserverEntry for the element reads from layout, see
    /// ResizeObserver/ResizeObserver.cpp.
    fn web_resize_observer_entry_geometry(read: *const c_void, element: *mut c_void, geometry: *mut EntryGeometry);
}

/// The box sizes and the content rect of an entry's target.
#[derive(Default)]
#[repr(C)]
struct EntryGeometry {
    border_box_size: RawSize,
    content_box_size: RawSize,
    device_pixel_content_box_size: RawSize,
    content_rect_x: f64,
    content_rect_y: f64,
    content_rect_width: f64,
    content_rect_height: f64,
}

// https://drafts.csswg.org/resize-observer-1/#resize-observer-entry-interface
#[derive(Trace)]
pub(crate) struct ResizeObserverEntry {
    target: CppCell,
    // NB: Each list of sizes holds one size.
    content_box_size: Ref<ResizeObserverSize>,
    border_box_size: Ref<ResizeObserverSize>,
    device_pixel_content_box_size: Ref<ResizeObserverSize>,
    content_rect: Ref<DOMRectReadOnly>,
}

impl Wrappable for ResizeObserverEntry {}

fn size_list<'vm>(cx: &CallContext<'vm>, size: Ref<ResizeObserverSize>) -> MarkedVec<'vm, Ref<ResizeObserverSize>> {
    let sizes = MarkedVec::with_capacity(cx.vm(), 1);
    sizes.push(size);
    sizes
}

impl ResizeObserverEntry {
    // https://drafts.csswg.org/resize-observer-1/#create-and-populate-resizeobserverentry-h
    pub(crate) fn create_and_populate(vm: &Vm, read: *const c_void, target: CppCell) -> Ref<Self> {
        // NB: The C++ hook calculates the box sizes and the content rect, which steps 3 to 8 read from layout.
        let mut geometry = EntryGeometry::default();
        // SAFETY: The read is the one the caller lends, the cell is a live Element, and the geometry outlives the call.
        unsafe { web_resize_observer_entry_geometry(read, target.as_ptr(), &raw mut geometry) };

        // 3. Set this.borderBoxSize slot to result of calculating box size given target and observedBox of "border-box".
        let border_box_size = ResizeObserverSize::create(vm, geometry.border_box_size);

        // 4. Set this.contentBoxSize slot to result of calculating box size given target and observedBox of "content-box".
        let content_box_size = ResizeObserverSize::create(vm, geometry.content_box_size);

        // 5. Set this.devicePixelContentBoxSize slot to result of calculating box size given target and observedBox of "device-pixel-content-box".
        let device_pixel_content_box_size = ResizeObserverSize::create(vm, geometry.device_pixel_content_box_size);

        // 6. Set this.contentRect to logical this.contentBoxSize given target and observedBox of "content-box".
        let content_rect = allocate(vm, |_| {
            DOMRectReadOnly::new(
                geometry.content_rect_x,
                geometry.content_rect_y,
                geometry.content_rect_width,
                geometry.content_rect_height,
            )
        });

        // 1. Let this be a new ResizeObserverEntry.
        // 2. Set this.target slot to target.
        allocate(vm, |_| Self {
            target,
            content_box_size,
            border_box_size,
            device_pixel_content_box_size,
            content_rect,
        })
    }

    pub(crate) fn border_box_size_value(&self) -> RawSize {
        self.border_box_size.size()
    }

    pub(crate) fn content_box_size_value(&self) -> RawSize {
        self.content_box_size.size()
    }

    pub(crate) fn device_pixel_content_box_size_value(&self) -> RawSize {
        self.device_pixel_content_box_size.size()
    }

    // https://drafts.csswg.org/resize-observer-1/#dom-resizeobserverentry-target
    pub(crate) fn target(&self, cx: &mut CallContext) -> WebIdlResult<CppInterface> {
        let target = NonNull::new(self.target.as_ptr()).expect("an entry has a target");
        // SAFETY: The entry keeps its target alive, an Element, which is a Bindings::GCAllocatedWrappable.
        Ok(unsafe { CppInterface::from_wrapper(wrap_wrappable(cx, target)) })
    }

    // https://drafts.csswg.org/resize-observer-1/#dom-resizeobserverentry-contentrect
    pub(crate) fn content_rect(&self, _: &mut CallContext) -> WebIdlResult<Ref<DOMRectReadOnly>> {
        Ok(self.content_rect)
    }

    // https://drafts.csswg.org/resize-observer-1/#dom-resizeobserverentry-borderboxsize
    pub(crate) fn border_box_size<'vm>(
        &self,
        cx: &mut CallContext<'vm>,
    ) -> WebIdlResult<MarkedVec<'vm, Ref<ResizeObserverSize>>> {
        Ok(size_list(cx, self.border_box_size))
    }

    // https://drafts.csswg.org/resize-observer-1/#dom-resizeobserverentry-contentboxsize
    pub(crate) fn content_box_size<'vm>(
        &self,
        cx: &mut CallContext<'vm>,
    ) -> WebIdlResult<MarkedVec<'vm, Ref<ResizeObserverSize>>> {
        Ok(size_list(cx, self.content_box_size))
    }

    // https://drafts.csswg.org/resize-observer-1/#dom-resizeobserverentry-devicepixelcontentboxsize
    pub(crate) fn device_pixel_content_box_size<'vm>(
        &self,
        cx: &mut CallContext<'vm>,
    ) -> WebIdlResult<MarkedVec<'vm, Ref<ResizeObserverSize>>> {
        Ok(size_list(cx, self.device_pixel_content_box_size))
    }
}
