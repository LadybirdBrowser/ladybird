/*
 * Copyright (c) 2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! ResizeObserverEntry, https://drafts.csswg.org/resize-observer-1/#resize-observer-entry-interface

use crate::bindings::world::on_main_thread;
use core::ptr::NonNull;

use libjs_rust::api::{MarkedVec, Trace, Vm};

use libweb_rust::dom::observer_geometry::{BoxSize, resize_observer_entry_geometry};

use super::resize_observation::element_node_cell;
use super::resize_observer_size::ResizeObserverSize;
use crate::bindings::WebIdlResult;
use crate::bindings::conversions::{CppInterface, FrozenArray, WorldArrays};
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::dom_node::wrap_wrappable;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::geometry::dom_rect_read_only::DOMRectReadOnly;

// https://drafts.csswg.org/resize-observer-1/#resize-observer-entry-interface
#[derive(Trace)]
pub(crate) struct ResizeObserverEntry {
    target: CppCell,
    // NB: Each list of sizes holds one size.
    content_box_size: Ref<ResizeObserverSize>,
    content_box_size_arrays: WorldArrays,
    border_box_size: Ref<ResizeObserverSize>,
    border_box_size_arrays: WorldArrays,
    device_pixel_content_box_size: Ref<ResizeObserverSize>,
    device_pixel_content_box_size_arrays: WorldArrays,
    content_rect: Ref<DOMRectReadOnly>,
}

impl Wrappable for ResizeObserverEntry {}

fn size_list<'vm>(
    cx: &BrandedCallContext<'vm>,
    size: Ref<ResizeObserverSize>,
) -> MarkedVec<'vm, Ref<ResizeObserverSize>> {
    let sizes = MarkedVec::with_capacity(cx.vm(), 1);
    sizes.push(size);
    sizes
}

impl ResizeObserverEntry {
    // https://drafts.csswg.org/resize-observer-1/#create-and-populate-resizeobserverentry-h
    pub(crate) fn create_and_populate(vm: &Vm, target: CppCell) -> Ref<Self> {
        // NB: libweb_rust calculates the box sizes and the content rect, which steps 3 to 8 read from layout.
        let geometry = resize_observer_entry_geometry(on_main_thread(vm), element_node_cell(&target));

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
            content_box_size_arrays: WorldArrays::default(),
            border_box_size,
            border_box_size_arrays: WorldArrays::default(),
            device_pixel_content_box_size,
            device_pixel_content_box_size_arrays: WorldArrays::default(),
            content_rect,
        })
    }

    pub(crate) fn border_box_size_value(&self) -> BoxSize {
        self.border_box_size.size()
    }

    pub(crate) fn content_box_size_value(&self) -> BoxSize {
        self.content_box_size.size()
    }

    pub(crate) fn device_pixel_content_box_size_value(&self) -> BoxSize {
        self.device_pixel_content_box_size.size()
    }

    // https://drafts.csswg.org/resize-observer-1/#dom-resizeobserverentry-target
    pub(crate) fn target(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<CppInterface> {
        let target = NonNull::new(self.target.as_ptr()).expect("an entry has a target");
        // SAFETY: The entry keeps its target alive, an Element, which is a Bindings::GCAllocatedWrappable.
        Ok(unsafe { CppInterface::from_wrapper(wrap_wrappable(cx, target)) })
    }

    // https://drafts.csswg.org/resize-observer-1/#dom-resizeobserverentry-contentrect
    pub(crate) fn content_rect(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<DOMRectReadOnly>> {
        Ok(self.content_rect)
    }

    // https://drafts.csswg.org/resize-observer-1/#dom-resizeobserverentry-borderboxsize
    pub(crate) fn border_box_size(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<FrozenArray> {
        self.border_box_size_arrays
            .get_or_create(cx, || FrozenArray::from_values(cx, size_list(cx, self.border_box_size)))
    }

    // https://drafts.csswg.org/resize-observer-1/#dom-resizeobserverentry-contentboxsize
    pub(crate) fn content_box_size(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<FrozenArray> {
        self.content_box_size_arrays.get_or_create(cx, || {
            FrozenArray::from_values(cx, size_list(cx, self.content_box_size))
        })
    }

    // https://drafts.csswg.org/resize-observer-1/#dom-resizeobserverentry-devicepixelcontentboxsize
    pub(crate) fn device_pixel_content_box_size(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<FrozenArray> {
        self.device_pixel_content_box_size_arrays.get_or_create(cx, || {
            FrozenArray::from_values(cx, size_list(cx, self.device_pixel_content_box_size))
        })
    }
}
