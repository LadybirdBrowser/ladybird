/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What ResizeObserver reads from the boxes of its targets.
//! https://drafts.csswg.org/resize-observer-1/

use crate::css::computed_value_views::containment_applies_to_principal_box;
use crate::css::css_enums::{content_visibility, writing_mode};
use crate::dom::cssom_view::{effective_zoom, forced_read, host_of, layout_node};
use crate::dom::hooks::{self, GeometryRead};
use crate::dom::node::NodeCell;
use crate::dom::node_ref::NodeRef;
use crate::layout::node_data::NodeKind;
use crate::painting::paint_read::{GeometryRead as _, PaintRead};
use crate::painting::{paintable_geometry, style_queries};
use crate::stage::MainThread;
use crate::stage::OnMainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// The box of a target that ResizeObserver observes.
/// https://drafts.csswg.org/resize-observer-1/#enumdef-resizeobserverboxoptions
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObservedBox {
    BorderBox,
    ContentBox,
    DevicePixelContentBox,
}

/// The inline and block lengths of a box, as a ResizeObserverSize holds them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BoxSize {
    pub inline_size: f64,
    pub block_size: f64,
}

/// The box sizes and the content rect of the target of a ResizeObserverEntry.
#[derive(Clone, Copy, Debug, Default)]
pub struct EntryGeometry {
    pub border_box_size: BoxSize,
    pub content_box_size: BoxSize,
    pub device_pixel_content_box_size: BoxSize,
    pub content_rect_x: f64,
    pub content_rect_y: f64,
    pub content_rect_width: f64,
    pub content_rect_height: f64,
}

/// What the committed box of a target says about its sizes, as the scaled lengths of its boxes.
struct TargetBox {
    content_width: f64,
    content_height: f64,
    border_box_width: f64,
    border_box_height: f64,
    padding_top: f64,
    padding_left: f64,
    effective_zoom: f64,
    is_horizontal: bool,
}

/// The committed box of `target`, if it has one that is not a non-replaced inline box, and whether the target has a box
/// at all, and whether that box is in a horizontal writing mode.
///
/// NB: Layout was up to date when observations were gathered, but a previous observer's callback may have invalidated
///     it before we get here. This matches the behavior of all major browsers.
fn target_box(main_thread: &MainThread<'_>, target: NodeRef) -> (Option<TargetBox>, Option<bool>) {
    let Some(host) = host_of(main_thread, target) else {
        return (None, None);
    };
    let Some(slot) = layout_node(main_thread, host, target) else {
        return (None, None);
    };
    host.read_rows(forced_read(), false, |rows| {
        let is_horizontal = rows
            .node_style_if_live(slot)
            .is_none_or(|style| style.writing_mode() == writing_mode::HORIZONTAL_TB);
        // INTEROP: Non-replaced inline boxes have no content area to observe, so they are reported with a size of 0x0.
        if rows.node_kind_if_live(slot) == Some(NodeKind::InlineNode) || !rows.paintable_row_is_populated(slot) {
            return (None, Some(is_horizontal));
        }
        let content = paintable_geometry::unbroken_content_size(rows, slot);
        let (_, padding, border) = paintable_geometry::unbroken_box_model(rows, slot);
        let target_box = TargetBox {
            content_width: content.width.to_double(),
            content_height: content.height.to_double(),
            border_box_width: (content.width + border.left + padding.left + border.right + padding.right).to_double(),
            border_box_height: (content.height + border.top + padding.top + border.bottom + padding.bottom).to_double(),
            padding_top: padding.top.to_double(),
            padding_left: padding.left.to_double(),
            effective_zoom: effective_zoom(rows, slot),
            is_horizontal,
        };
        (Some(target_box), Some(is_horizontal))
    })
}

/// https://drafts.csswg.org/css-viewport/#unscaled
fn unscaled(value: f64, effective_zoom: f64) -> f64 {
    if effective_zoom == 1.0 {
        value
    } else {
        value / effective_zoom
    }
}

/// https://drafts.csswg.org/resize-observer-1/#calculate-box-size
fn calculate_box_size_of(
    main_thread: &mut MainThread<'_>,
    target: NodeRef,
    target_box: Option<&TargetBox>,
    observed_box: ObservedBox,
) -> BoxSize {
    // FIXME: If target is an SVGGraphicsElement that does not have an associated CSS layout box:
    // Otherwise:
    let Some(target_box) = target_box else {
        return BoxSize::default();
    };

    // https://drafts.csswg.org/css-viewport/#zoom-om
    // All other APIs related to element geometries must return unscaled lengths (except as detailed below).
    // NB: The device pixel content box is measured in device pixels, so it stays scaled.
    let zoom = target_box.effective_zoom;
    let (width, height) = match observed_box {
        // -> If observedBox is "border-box"
        // 1. Set computedSize's inlineSize attribute to target's border area inline length.
        // 2. Set computedSize's blockSize attribute to target's border area block length.
        ObservedBox::BorderBox => (
            unscaled(target_box.border_box_width, zoom),
            unscaled(target_box.border_box_height, zoom),
        ),
        // -> If observedBox is "content-box"
        // 1. Set computedSize's inlineSize attribute to target's content area inline length.
        // 2. Set computedSize's blockSize attribute to target's content area block length.
        ObservedBox::ContentBox => (
            unscaled(target_box.content_width, zoom),
            unscaled(target_box.content_height, zoom),
        ),
        // -> If observedBox is "device-pixel-content-box"
        // 1. Set computedSize's inlineSize attribute to target's content area inline length, in integral device
        //    pixels.
        // 2. Set computedSize's blockSize attribute to target's content area block length, in integral device pixels.
        ObservedBox::DevicePixelContentBox => {
            let device_pixel_ratio = hooks::prepare_geometry_read(main_thread, target, GeometryRead::DocumentState)
                .device_pixels_per_css_pixel;
            (
                (target_box.content_width * device_pixel_ratio).round(),
                (target_box.content_height * device_pixel_ratio).round(),
            )
        }
    };

    // NB: The inline and block lengths follow the writing mode of the target.
    if target_box.is_horizontal {
        BoxSize {
            inline_size: width,
            block_size: height,
        }
    } else {
        BoxSize {
            inline_size: height,
            block_size: width,
        }
    }
}

/// The size of the box `observed_box` of `target`.
/// https://drafts.csswg.org/resize-observer-1/#calculate-box-size
pub fn calculate_box_size(cx: impl OnMainThread, target: &NodeCell, observed_box: ObservedBox) -> BoxSize {
    let (mut main_thread, target) = crate::dom::bindings::main_thread_and_node(cx, target);
    let (target_box, _) = target_box(&main_thread, target);
    calculate_box_size_of(&mut main_thread, target, target_box.as_ref(), observed_box)
}

/// Whether `target` is among the skipped contents of a flat-tree ancestor, which content-visibility: hidden makes skip
/// its contents.
/// https://drafts.csswg.org/css-contain-2/#skips-its-contents
pub fn is_in_skipped_contents(cx: impl OnMainThread, target: &NodeCell) -> bool {
    let (main_thread, target) = crate::dom::bindings::main_thread_and_node(cx, target);
    let Some(host) = host_of(&main_thread, target) else {
        return false;
    };
    let mut ancestor_rows = Vec::new();
    let mut ancestor = crate::dom::queries::flat_tree_parent(target);
    while let Some(node) = ancestor {
        if let Some(slot) = layout_node(&main_thread, host, node) {
            ancestor_rows.push(slot);
        }
        ancestor = crate::dom::queries::flat_tree_parent(node);
    }
    if ancestor_rows.is_empty() {
        return false;
    }
    host.read_rows(forced_read(), false, |rows| {
        ancestor_rows.into_iter().any(|slot| {
            rows.node_style_if_live(slot)
                .is_some_and(|style| style.content_visibility() == content_visibility::HIDDEN)
                && containment_applies_to_principal_box(style_queries::display(rows, slot))
        })
    })
}

/// What creating and populating a ResizeObserverEntry for `target` reads from its boxes.
/// https://drafts.csswg.org/resize-observer-1/#create-and-populate-resizeobserverentry-h
pub fn resize_observer_entry_geometry(cx: impl OnMainThread, target: &NodeCell) -> EntryGeometry {
    let (mut main_thread, target) = crate::dom::bindings::main_thread_and_node(cx, target);
    let (target_box, is_horizontal) = target_box(&main_thread, target);
    let target_box = target_box.as_ref();
    let mut size_of = |observed_box| calculate_box_size_of(&mut main_thread, target, target_box, observed_box);

    // 3. Set this.borderBoxSize slot to result of calculating box size given target and observedBox of "border-box".
    let border_box_size = size_of(ObservedBox::BorderBox);

    // 4. Set this.contentBoxSize slot to result of calculating box size given target and observedBox of "content-box".
    let content_box_size = size_of(ObservedBox::ContentBox);

    // 5. Set this.devicePixelContentBoxSize slot to result of calculating box size given target and observedBox of
    //    "device-pixel-content-box".
    let device_pixel_content_box_size = size_of(ObservedBox::DevicePixelContentBox);

    // 6. Set this.contentRect to logical this.contentBoxSize given target and observedBox of "content-box".
    // NB: The contentRect is in physical coordinates, so the logical sizes are mapped back to a width and a height.
    let (mut width, mut height) = (content_box_size.inline_size, content_box_size.block_size);
    if is_horizontal == Some(false) {
        core::mem::swap(&mut width, &mut height);
    }

    // 7. If target is not an SVG element or target is an SVG element with an associated CSS layout box do these steps:
    // 8. If target is an SVG element without an associated CSS layout box do these steps:
    //    Set this.contentRect.top and this.contentRect.left to 0.
    let (mut x, mut y) = (0.0, 0.0);
    if let Some(target_box) = target_box
        && !target.class_id().is_a(crate::dom::node_class::NodeClassId::SVGElement)
    {
        // NB: The padding is unscaled, as the sizes are.
        //     https://drafts.csswg.org/css-viewport/#zoom-om
        // Set this.contentRect.top to target.padding top.
        y = unscaled(target_box.padding_top, target_box.effective_zoom);
        // Set this.contentRect.left to target.padding left.
        x = unscaled(target_box.padding_left, target_box.effective_zoom);
    }

    EntryGeometry {
        border_box_size,
        content_box_size,
        device_pixel_content_box_size,
        content_rect_x: x,
        content_rect_y: y,
        content_rect_width: width,
        content_rect_height: height,
    }
}
