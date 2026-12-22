/*
 * Copyright (c) 2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! ResizeObservation, https://drafts.csswg.org/resize-observer-1/#resize-observation-interface

use core::cell::Cell;
use core::ffi::c_void;
use libweb_rust::dom::bindings::OnMainThread;

use libweb_rust::dom::bindings::{TreeLink, tree_link};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::observer_geometry::{BoxSize, ObservedBox, calculate_box_size, is_in_skipped_contents};

use super::resize_observer::ResizeObserverBoxOptions;
use crate::bindings::cpp_cell::{CppCell, WeakCppCell};

/// https://drafts.csswg.org/resize-observer-1/#calculate-box-size
pub(crate) fn compute_box_size(
    target: &CppCell,
    observed_box: ResizeObserverBoxOptions,
    cx: impl OnMainThread,
) -> BoxSize {
    let observed_box = match observed_box {
        ResizeObserverBoxOptions::BorderBox => ObservedBox::BorderBox,
        ResizeObserverBoxOptions::ContentBox => ObservedBox::ContentBox,
        ResizeObserverBoxOptions::DevicePixelContentBox => ObservedBox::DevicePixelContentBox,
    };
    calculate_box_size(cx, element_node_cell(target), observed_box)
}

/// The node whose cell the CppCell of an Element holds.
pub(crate) fn element_node_cell(target: &CppCell) -> &NodeCell {
    // SAFETY: The cell is a live Element, which is a node, kept alive for as long as the CppCell.
    unsafe { &*target.as_ptr().cast_const().cast::<NodeCell>() }
}

// https://drafts.csswg.org/resize-observer-1/#calculate-depth-for-node
pub(crate) fn calculate_depth_for_node(node: &CppCell, cx: impl OnMainThread) -> usize {
    // 1. Let p be the parent-traversal path from node to a root Element of this element’s flattened DOM tree.
    // 2. Return number of nodes in p.
    let mut depth = 0;
    let mut current = Some(element_node_cell(node));
    while let Some(node) = current {
        depth += 1;
        // SAFETY: The walk calls into no C++, so the ancestors of the node stay alive while it runs.
        current = unsafe { tree_link(cx, node, TreeLink::Parent) };
    }
    depth
}

// https://drafts.csswg.org/resize-observer-1/#resize-observation-interface
pub(crate) struct ResizeObservation {
    target: WeakCppCell,
    observed_box: ResizeObserverBoxOptions,
    // NB: The list of last reported sizes always holds one size, as each list of sizes of an entry does.
    last_reported_size: Cell<BoxSize>,
    // The serial number of the first rendering update that gathers the observation.
    first_rendering_update_to_gather: Cell<u64>,
}

impl ResizeObservation {
    // https://drafts.csswg.org/resize-observer-1/#dom-resizeobservation-resizeobservation
    pub(crate) fn new(target: WeakCppCell, observed_box: ResizeObserverBoxOptions) -> Self {
        Self {
            target,
            observed_box,
            // 4. Set this internal lastReportedSizes slot to [(-1,-1)].
            last_reported_size: Cell::new(BoxSize {
                inline_size: -1.0,
                block_size: -1.0,
            }),
            first_rendering_update_to_gather: Cell::new(0),
        }
    }

    pub(crate) fn target(&self) -> Option<CppCell> {
        self.target.get()
    }

    pub(crate) fn is_target(&self, element: *mut c_void) -> bool {
        self.target.get().is_some_and(|target| target.as_ptr() == element)
    }

    pub(crate) fn has_target(&self) -> bool {
        self.target.get().is_some()
    }

    pub(crate) fn observed_box(&self) -> ResizeObserverBoxOptions {
        self.observed_box
    }

    pub(crate) fn set_last_reported_size(&self, size: BoxSize) {
        self.last_reported_size.set(size);
    }

    pub(crate) fn first_rendering_update_to_gather(&self) -> u64 {
        self.first_rendering_update_to_gather.get()
    }

    pub(crate) fn set_first_rendering_update_to_gather(&self, serial: u64) {
        self.first_rendering_update_to_gather.set(serial);
    }

    // https://drafts.csswg.org/resize-observer-1/#dom-resizeobservation-isactive
    pub(crate) fn is_active(&self, cx: impl OnMainThread) -> bool {
        let Some(target) = self.target.get() else {
            return false;
        };

        // https://drafts.csswg.org/css-contain-2/#cv-notes
        // "From the perspective of a ResizeObserver, the skipped contents of an element never change their size. If
        //  these elements become non-skipped later, the resize observation will be delivered if the new size differs
        //  from the last size used to notify the resize observer."
        if is_in_skipped_contents(cx, element_node_cell(&target)) {
            return false;
        }

        // 1. Set currentSize by calculate box size given target and observedBox.
        let current_size = compute_box_size(&target, self.observed_box, cx);

        // 2. Return true if currentSize is not equal to the first entry in this.lastReportedSizes.
        // 3. Return false.
        self.last_reported_size.get() != current_size
    }
}
