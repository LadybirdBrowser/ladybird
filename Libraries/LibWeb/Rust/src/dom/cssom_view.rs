/*
 * Copyright (c) 2018-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022-2023, Sam Atkins <atkinssj@serenityos.org>
 * Copyright (c) 2025, Simon Farre <simon.farre.cx@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of Element and HTMLElement that CSSOM View defines from the boxes of an element: its scroll position and
//! scrolling area, its client and offset sizes, and its offset position and parent.
//! https://drafts.csswg.org/cssom-view/
//!
//! Each algorithm brings layout up to date for what it reads, and then reads the rows of the document's layout itself.

use core::cell::{Cell, UnsafeCell};

use libgc_api::Trace;

use crate::css::css_enums::{line_style, overflow, scroll_snap_strictness};
use crate::css::css_pixels::{CssPixelPoint, CssPixelRect, CssPixelSize, CssPixels};
use crate::css::display::FfiDisplay;
use crate::css::style::sheet_input;
use core::ffi::c_void;
use core::ops::ControlFlow;
use core::ptr::NonNull;

use libcompositing_rust::scrolling::scroll_snap_selection::SnapSelectionStrategy;
use libcompositing_rust::scrolling::{SnapDestination, SnappedAreas};

use crate::css::computed_value_views::ComputedValuesView;
use crate::css::style::computed_style_read::has_inclusive_ancestor_hidden_by_display_none;
use crate::css::style::reaction_application::FfiStyleUpdateMode;
use crate::css::style::sheet_input::host_if_made;
use crate::css::style::style_update::{update_style, update_style_for_element};
use crate::dom::abstract_element::AbstractElement;
use crate::dom::bindings::OnMainThreadByContract;
use crate::dom::box_description::FfiAsyncScrollNodeStableId;
use crate::dom::dispatch::{self, EVENT_INIT_BUBBLES};
use crate::dom::document::request_frame_for_pending_repaint;
use crate::dom::document::{
    UpdateLayoutReason, box_whose_committed_rect_answers_read, box_whose_committed_size_answers_read, is_active,
    is_running_update_layout, lay_out_skipped_contents_for_read, layout_is_up_to_date, update_layout,
    update_layout_if_needed_for_node, update_layout_that_sizes_viewport_of,
};
use crate::dom::element::{as_element, set_inline_style_property};
use crate::dom::element_visibility::{
    is_in_content_visibility_hidden_skipped_contents, nodes_touched_by_range, show_auto_content_visibility_around,
};
use crate::dom::entry_node::EntryNode;
use crate::dom::event_target::{EventTargetCell, EventTargetMember, EventTargetRef};
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodeType;
use crate::dom::node_directory::unique_id;
use crate::dom::node_ref::{NodeRef, RawNodeRef, RawNullableNodeRef};
use crate::dom::promise::{self, PromiseRef};
use crate::dom::range::{RangeCell, range_boundary_points, range_contains_node};
use crate::dom::rare_extras::{ensure_rare_extras, rare_extras};
use crate::dom::scroll_hooks::{self, CompositorScrollRequest, ScrollBehavior};
use crate::html::html_image_element::images_did_set_viewport_rect;
use crate::html::input_shadow_tree;
pub use crate::html::key_input::KeyScroll;
use crate::html::navigable::LocalNavigableRef;
use crate::html::navigable_container::{container_of_node_navigable, node_navigable};
use crate::html::scroll_into_view::ScrollIntoViewAlignment;
use crate::layout::FfiCssPixelRect;
use crate::layout::host_reads::row_scroll_offset;
use crate::layout::layout_changes::set_element_scroll_offset;
use crate::layout::node_data::{NodeFlag, NodeKind, NodeSlotId};
use crate::layout::node_facts::{NodeShape as _, kind_is_box};
use crate::layout::script_entries::{TextRange, text_range_rects, unrendered_text_rect};
use crate::layout::used_values::FfiCssPixelSize;
use crate::painting::ffi::{ScrollDirection, render_state_has_paintable_row};
use crate::painting::hit_test::to_css_point;
use crate::painting::host::FfiNaturalSize;
use crate::painting::paint_changes::set_viewport_scroll_offset;
use crate::painting::paint_read::{GeometryRead as _, PaintRead, PaintRow};
use crate::painting::paintable_data::{
    SELECTION_STATE_END, SELECTION_STATE_FULL, SELECTION_STATE_START, SELECTION_STATE_START_AND_END,
};
use crate::painting::space::{PagePoint, PageRect, PlacedContext};
use crate::painting::viewport_mapping::{
    ResolvedViewportMapping, ViewportMapping, ViewportSpace, resolved_viewport_mapping,
};
use crate::painting::visual_context::ClipBehavior;
use crate::painting::{client_rects, paintable_geometry, style_queries};
use crate::render_state::{DocumentHost, ScriptForcedRead};
use crate::stage::MainThread;
use crate::stage::MayRunScript;
use crate::stage::OnMainThread;
use libcompositing_rust::scrolling::AsyncScrollNodeKind;

/// Mints the forced read of a script call that reaches the host through this module.
pub(crate) struct ScriptEntry {
    _private: (),
}

/// The forced read of the script call that reached this module.
pub(crate) fn forced_read() -> ScriptForcedRead {
    ScriptForcedRead::at_script_entry(&ScriptEntry { _private: () })
}

/// The members of Element and HTMLElement that this module answers.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayoutMetric {
    ScrollTop,
    ScrollLeft,
    ScrollWidth,
    ScrollHeight,
    ClientTop,
    ClientLeft,
    ClientWidth,
    ClientHeight,
    OffsetTop,
    OffsetLeft,
    OffsetWidth,
    OffsetHeight,
    HTMLImageElementX,
    HTMLImageElementY,
}

unsafe extern "C" {
    // None of these runs script, or updates style or layout.
    fn web_dom_document_page_scales(document: RawNodeRef, scales: &mut PageScales);
    fn web_html_schedule_event_loop();
}

/// The scales of the page of a document.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PageScales {
    pub device_pixels_per_css_pixel: f64,
    pub zoom_level: f64,
}

pub(crate) fn page_scales(document: NodeRef) -> PageScales {
    let mut scales = PageScales::default();
    // SAFETY: The document is live.
    unsafe { web_dom_document_page_scales(document, &mut scales) };
    scales
}

/// The viewport of the navigable of `document`, or zero without a navigable: where it is scrolled to and its size, as
/// they are, without bringing layout up to date.
pub(crate) fn viewport_rect(document: NodeRef) -> CssPixelRect {
    node_navigable(document).map_or_else(CssPixelRect::default, LocalNavigableRef::viewport_rect)
}

/// Where the viewport of the navigable of `document` is scrolled to.
pub(crate) fn viewport_scroll_offset(document: NodeRef) -> CssPixelPoint {
    let viewport = viewport_rect(document);
    CssPixelPoint::new(viewport.x, viewport.y)
}

/// The mapping from the boxes of `document` in `host` to its viewport, which maps nothing where it is not rendered.
pub(crate) fn viewport_mapping_of(
    main_thread: &MainThread<'_>,
    host: &DocumentHost,
    document: NodeRef,
) -> ResolvedViewportMapping {
    if !document.cpp_flags().is_rendered() {
        return ResolvedViewportMapping::unmapped();
    }
    let read = host.begun_read_of_script_call(forced_read());
    let device_pixels_per_css_pixel = page_scales(document).device_pixels_per_css_pixel;
    resolved_viewport_mapping(main_thread, host, read, device_pixels_per_css_pixel as f32)
}

/// The scrollingElement of `document`, as of layout that is up to date.
pub fn scrolling_element(cx: impl OnMainThread, document: &NodeCell) -> Option<NodeRef> {
    let (mut main_thread, document) = crate::dom::bindings::may_run_script_and_node(cx, document);
    // NB: Whether the body element is potentially scrollable is read from up-to-date layout.
    if document.document_core().in_quirks_mode() && crate::html::body::body_element(document).is_some() {
        update_layout(
            &mut main_thread,
            document,
            UpdateLayoutReason::ElementIsPotentiallyScrollable,
        );
    }
    scrolling_element_without_layout_update(&main_thread, document)
}

/// https://drafts.csswg.org/cssom-view/#dom-document-scrollingelement
/// NB: The source of a timeline is also found while layout is updated, so this reads the box and the style that the
///     document has.
pub(crate) fn scrolling_element_without_layout_update(
    main_thread: &MainThread<'_>,
    document: NodeRef,
) -> Option<NodeRef> {
    // 1. If the Document is in quirks mode, follow these substeps:
    if document.read(main_thread).document_core().in_quirks_mode() {
        // 1. If the body element exists, and it is not potentially scrollable, return the body element and abort
        //    these steps. For this purpose, a value of overflow:clip on the the body element's parent element must be
        //    treated as overflow:hidden.
        // 2. Return null and abort these steps.
        let body = crate::html::body::body_element(document)?;
        return (!is_potentially_scrollable_without_layout_update(
            main_thread,
            body,
            TreatOverflowClipOnBodyParentAsOverflowHidden::Yes,
        ))
        .then_some(body);
    }

    // 2. If there is a root element, return the root element and abort these steps.
    // 3. Return null.
    document_element(document)
}

/// Whether the body element `body` is potentially scrollable, as of layout that is up to date.
fn is_potentially_scrollable(main_thread: &mut MayRunScript<'_>, body: NodeRef) -> bool {
    // NOTE: Ensure that layout is up-to-date before looking at metrics.
    update_layout(
        main_thread,
        body.document(),
        UpdateLayoutReason::ElementIsPotentiallyScrollable,
    );
    is_potentially_scrollable_without_layout_update(
        main_thread,
        body,
        TreatOverflowClipOnBodyParentAsOverflowHidden::No,
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TreatOverflowClipOnBodyParentAsOverflowHidden {
    No,
    Yes,
}

/// https://drafts.csswg.org/cssom-view/#potentially-scrollable
fn is_potentially_scrollable_without_layout_update(
    main_thread: &MainThread<'_>,
    body: NodeRef,
    treat_overflow_clip_on_body_parent_as_overflow_hidden: TreatOverflowClipOnBodyParentAsOverflowHidden,
) -> bool {
    // NB: The body element is always the child of an html element.
    let parent = body
        .parent()
        .filter(|parent| parent.is_element())
        .expect("the body element has a parent element");
    let overflow_of = |element: NodeRef| {
        let style = element.read(main_thread).as_element()?.installed_style()?;
        let values = style.computed_values();
        Some((values.overflow_x(), values.overflow_y()))
    };

    // An element body (which will be the body element) is potentially scrollable if all of the following conditions are
    // true:
    let class_id = body.class_id();
    assert!(class_id.is_a(NodeClassId::HTMLBodyElement) || class_id.is_a(NodeClassId::HTMLFrameSetElement));

    // - body has an associated box.
    if !body.cpp_flags().has_layout_box() {
        return false;
    }

    // - body's parent element's computed value of the overflow-x or overflow-y properties is neither visible nor clip.
    let Some((parent_overflow_x, parent_overflow_y)) = overflow_of(parent) else {
        return false;
    };
    if parent_overflow_x == overflow::VISIBLE || parent_overflow_y == overflow::VISIBLE {
        return false;
    }
    // NB: When treating 'overflow:clip' as 'overflow:hidden', we can never fail this condition.
    if treat_overflow_clip_on_body_parent_as_overflow_hidden == TreatOverflowClipOnBodyParentAsOverflowHidden::No
        && (parent_overflow_x == overflow::CLIP || parent_overflow_y == overflow::CLIP)
    {
        return false;
    }

    // - body's computed value of the overflow-x or overflow-y properties is neither visible nor clip.
    let Some((overflow_x, overflow_y)) = overflow_of(body) else {
        return false;
    };
    let is_visible_or_clip = |value| value == overflow::VISIBLE || value == overflow::CLIP;
    !is_visible_or_clip(overflow_x) && !is_visible_or_clip(overflow_y)
}

/// https://drafts.csswg.org/css-viewport/#unscaled
/// The unscaled value of a CSS length relative to an element is the scaled value divided by the element's effective
/// zoom.
pub(crate) fn unscaled(value: CssPixels, effective_zoom: f64) -> CssPixels {
    if effective_zoom == 1.0 {
        return value;
    }
    CssPixels::nearest_value_for(value.to_double() / effective_zoom)
}

/// The effective zoom of the box in `slot`, or 1 for a box without style.
pub(crate) fn effective_zoom(rows: &impl PaintRead, slot: NodeSlotId) -> f64 {
    rows.node_style_if_live(slot)
        .map_or(1.0, |style| f64::from(style.effective_zoom()))
}

/// https://dom.spec.whatwg.org/#document-element
pub(crate) fn document_element(document: NodeRef) -> Option<NodeRef> {
    document.children().find(|child| child.is_element())
}

/// The host of the render state of the document of `element`, if a style engine tracks it.
pub(crate) fn host_of<'a>(main_thread: &'a MainThread<'_>, element: NodeRef) -> Option<&'a DocumentHost> {
    element.read(main_thread).document_core().style_engine_host()
}

/// The row of the layout node of `element`, if it has one: the row the document's layout bound the element to.
#[inline]
pub(crate) fn layout_node(main_thread: &MainThread<'_>, host: &DocumentHost, element: NodeRef) -> Option<NodeSlotId> {
    let style_node = element.read(main_thread).core().style_node_id()?;
    let identities = host.row_identities(forced_read());
    identities.bound_row(style_node)
}

/// The row of the layout node of an element or a pseudo-element, if it has one.
pub(crate) fn layout_node_of_abstract_element(
    main_thread: &MainThread<'_>,
    host: &DocumentHost,
    abstract_element: AbstractElement,
) -> Option<NodeSlotId> {
    let AbstractElement {
        element,
        pseudo_element,
    } = abstract_element;
    let Some(pseudo_element) = pseudo_element else {
        return layout_node(main_thread, host, element);
    };
    host.row_identities(forced_read())
        .bound_pseudo_element_row(element.style_node_id()?, pseudo_element + 1)
}

/// The row of the principal box of the element whose layout node is in `slot`.
/// https://drafts.csswg.org/css-tables-3/#table-wrapper-box
#[inline]
pub(crate) fn principal_box(rows: &impl PaintRead, slot: NodeSlotId) -> NodeSlotId {
    // The table wrapper box is the principal box of a table, and contains its caption boxes.
    if !style_queries::display(rows, slot).is_table_inside() {
        return slot;
    }
    match rows.node_parent_if_live(slot) {
        Some(parent) if rows.node_kind_if_live(parent) == Some(NodeKind::TableWrapper) => parent,
        _ => slot,
    }
}

/// Whether the box in `slot` or one of its ancestors is sticky positioned or shifted with the scroll of its default
/// anchor, either of which moves the box by an offset that depends on the scroll position.
fn has_sticky_or_anchor_scroll_shifted_inclusive_ancestor(rows: &impl PaintRead, slot: NodeSlotId) -> bool {
    let compensates_for_scroll =
        NodeFlag::CompensatesForHorizontalScroll as u32 | NodeFlag::CompensatesForVerticalScroll as u32;
    let mut node = slot;
    while let Some(row) = rows.node(node) {
        if row.flags() & compensates_for_scroll != 0 || row.style().is_some_and(style_queries::is_sticky_position) {
            return true;
        }
        node = row.parent();
    }
    false
}

/// Whether `element` is the root element of its document, and whether it is its body element.
fn root_and_body(element: NodeRef) -> (bool, bool) {
    let document = element.document();
    let is_root = document_element(document) == Some(element);
    let is_body = crate::html::body::body_element(document) == Some(element);
    (is_root, is_body)
}

/// https://drafts.csswg.org/cssom-view/#dom-element-scrolltop
/// https://drafts.csswg.org/cssom-view/#dom-element-scrollleft
pub(crate) fn scroll_position(main_thread: &mut MayRunScript<'_>, element: NodeRef, metric: LayoutMetric) -> f64 {
    let element = element_for_scrolling(main_thread, element);
    let is_top = metric == LayoutMetric::ScrollTop;

    // 1. Let document be the element’s node document.
    let document = element.document();

    // 2. If document is not the active document, return zero and terminate these steps.
    if !is_active(document) {
        return 0.0;
    }

    // 3. Let window be the value of document’s defaultView attribute.
    // FIXME: The specification expects defaultView to be a Window object, but defaultView actually returns a
    //        WindowProxy object.
    // 4. If window is null, return zero and terminate these steps.
    if document.window().is_none() {
        return 0.0;
    }

    // 5. If the element is the root element and document is in quirks mode, return zero and terminate these steps.
    let (is_root, is_body) = root_and_body(element);
    let in_quirks_mode = document.read(main_thread).document_core().in_quirks_mode();
    if is_root && in_quirks_mode {
        return 0.0;
    }

    // NOTE: Ensure that layout is up-to-date before looking at metrics.
    let reason = if is_top {
        UpdateLayoutReason::ElementScrollTop
    } else {
        UpdateLayoutReason::ElementScrollLeft
    };
    update_layout_if_needed_for_node(main_thread, element, reason);
    let window_scroll_position = || {
        let viewport = viewport_rect(document);
        if is_top { viewport.y } else { viewport.x }.to_double()
    };

    // 6. If the element is the root element return the value of scrollY on window.
    if is_root {
        return window_scroll_position();
    }

    // 7. If the element is the body element, document is in quirks mode, and the element is not potentially
    //    scrollable, return the value of scrollY on window.
    if is_body && in_quirks_mode {
        // NB: Finding out whether the element is potentially scrollable can update layout, which can scroll the
        //     viewport, so the scroll position of the window is read after it.
        if !is_potentially_scrollable(main_thread, element) {
            return window_scroll_position();
        }
    }

    // 8. If the element does not have any associated box, return zero and terminate these steps.
    // NB: A box that is not a scroll container is never scrolled away from its default alignment, even if it keeps a
    //     stored scroll offset from when it was one for restoration when it becomes one again.
    let Some((scroll_offset, effective_zoom)) = scrolling_box_of(main_thread, element) else {
        return 0.0;
    };

    // 9. Return the y-coordinate of the scrolling area at the alignment point with the top of the padding edge of the
    //    element.
    // FIXME: Is this correct?
    let offset = if is_top { scroll_offset.y } else { scroll_offset.x };
    unscaled(offset, effective_zoom).to_double()
}

/// https://drafts.csswg.org/cssom-view/#dom-element-scrollwidth
/// https://drafts.csswg.org/cssom-view/#dom-element-scrollheight
fn scroll_size(main_thread: &mut MayRunScript<'_>, element: NodeRef, metric: LayoutMetric) -> i32 {
    let is_width = metric == LayoutMetric::ScrollWidth;

    // 1. Let document be the element’s node document.
    let document = element.document();

    // 2. If document is not the active document, return zero and terminate these steps.
    if !is_active(document) {
        return 0;
    }

    // NOTE: Ensure that layout is up-to-date before looking at metrics.
    let reason = if is_width {
        UpdateLayoutReason::ElementScrollWidth
    } else {
        UpdateLayoutReason::ElementScrollHeight
    };
    update_layout(main_thread, document, reason);
    lay_out_skipped_contents_for_read(main_thread, document, [element], reason);
    let scrolling_element = element_for_scrolling(main_thread, element);
    let host = host_of(main_thread, element).expect("an active document has a render state");
    let viewport_slot = host
        .row_identities(forced_read())
        .bound_viewport_row()
        .expect("an active document has a viewport box");
    let element_slot = layout_node(main_thread, host, element);
    let scrolling_slot = (scrolling_element != element)
        .then(|| layout_node(main_thread, host, scrolling_element))
        .flatten();
    let size_of = |rect: PageRect| if is_width { rect.width() } else { rect.height() };
    let (viewport_scrollable_overflow_rect, element_scrolling_area) = host.read_rows(forced_read(), true, |rows| {
        assert!(rows.paintable_row_is_populated(viewport_slot));
        let viewport_scrollable_overflow_rect = paintable_geometry::page_scrollable_overflow_rect(rows, viewport_slot)
            .expect("the viewport box has a scrollable overflow rect");
        let element_scrolling_area = element_slot
            .filter(|&slot| rows.paintable_row_is_populated(slot))
            .map(|slot| {
                if let Some(inner) = rows
                    .fieldset_scroll_box(slot)
                    .filter(|&inner| rows.paintable_row_is_populated(inner))
                {
                    let padding = paintable_geometry::committed_padding(rows, slot);
                    let extra = if is_width {
                        padding.left + padding.right
                    } else {
                        padding.top + padding.bottom
                    };
                    return paintable_geometry::page_scrollable_overflow_rect(rows, inner)
                        .map(|rect| unscaled(size_of(rect) + extra, effective_zoom(rows, slot)));
                }
                // INTEROP: A text field's scrolling area is that of the box its text scrolls in, grown by the field's
                //          padding and anything else beside that box.
                if let Some(scrolling_slot) = scrolling_slot.filter(|&inner| rows.paintable_row_is_populated(inner)) {
                    let padding_box_size =
                        |slot| size_of(paintable_geometry::page_first_fragment_padding_box_rect(rows, slot));
                    let beside = padding_box_size(slot) - padding_box_size(scrolling_slot);
                    return paintable_geometry::page_scrollable_overflow_rect(rows, scrolling_slot)
                        .map(|rect| unscaled(size_of(rect) + beside, effective_zoom(rows, slot)));
                }
                // NB: The scrolling area of a table is that of its wrapper box, which contains its captions.
                let slot = principal_box(rows, slot);
                paintable_geometry::page_scrollable_overflow_rect(rows, slot)
                    .map(|rect| unscaled(size_of(rect), effective_zoom(rows, slot)))
            });
        (viewport_scrollable_overflow_rect, element_scrolling_area)
    });

    // 3. Let viewport width be the width of the viewport excluding the width of the scroll bar, if any, or zero if
    //    there is no viewport.
    let viewport_size = size_of(PageRect::new(viewport_rect(document))).to_int();
    // INTEROP: The scrolling area width is rounded to the nearest integer rather than truncated, as browsers do.
    let viewport_scrolling_area_size = size_of(viewport_scrollable_overflow_rect).round().to_int();

    // 4. If the element is the root element and document is not in quirks mode return max(viewport scrolling area
    //    width, viewport width).
    let (is_root, is_body) = root_and_body(element);
    let in_quirks_mode = document.read(main_thread).document_core().in_quirks_mode();
    if is_root && !in_quirks_mode {
        return viewport_scrolling_area_size.max(viewport_size);
    }

    // 5. If the element is the body element, document is in quirks mode and the element is not potentially
    //    scrollable, return max(viewport scrolling area width, viewport width).
    if is_body && in_quirks_mode && !is_potentially_scrollable(main_thread, element) {
        return viewport_scrolling_area_size.max(viewport_size);
    }

    // 6. If the element does not have any associated box return zero and terminate these steps.
    // 7. Return the width of the element’s scrolling area.
    // INTEROP: The result is rounded to the nearest integer rather than truncated, as browsers do.
    element_scrolling_area.flatten().map_or(0, |size| size.round().to_int())
}

/// https://drafts.csswg.org/cssom-view/#dom-element-clientwidth
/// https://drafts.csswg.org/cssom-view/#dom-element-clientheight
fn client_size(main_thread: &mut MayRunScript<'_>, element: NodeRef, metric: LayoutMetric) -> i32 {
    let is_width = metric == LayoutMetric::ClientWidth;
    let size_of = |rect: CssPixelRect| if is_width { rect.width } else { rect.height };

    // NOTE: We do step 2 before step 1 here since step 2 can exit early without needing to perform layout.

    // 2. If the element is the root element and the element’s node document is not in quirks mode, or if the element
    //    is the HTML body element and the element’s node document is in quirks mode, return the viewport width
    //    excluding the size of a rendered scroll bar (if any).
    let document = element.document();
    let in_quirks_mode = document.read(main_thread).document_core().in_quirks_mode();
    let class_id = element.class_id();
    if (class_id.is_a(NodeClassId::HTMLHtmlElement) && !in_quirks_mode)
        || (class_id.is_a(NodeClassId::HTMLBodyElement) && in_quirks_mode)
    {
        update_layout_that_sizes_viewport_of(main_thread, document);
        return size_of(viewport_rect(document)).to_int();
    }

    // NOTE: Ensure that layout is up-to-date before looking at metrics.
    let reason = if is_width {
        UpdateLayoutReason::ElementClientWidth
    } else {
        UpdateLayoutReason::ElementClientHeight
    };
    let committed = box_whose_committed_size_answers_read(main_thread, element, reason);
    let Some(host) = host_of(main_thread, element) else {
        return 0;
    };
    let Some(slot) = committed.or_else(|| layout_node(main_thread, host, element)) else {
        return 0;
    };

    host.read_rows(forced_read(), false, |rows| {
        // NB: The CSS layout box of a table is its wrapper box, which has the borders of the table inside it.
        let slot = principal_box(rows, slot);

        // 1. If the element has no associated CSS layout box or if the CSS layout box is inline, return zero.
        if rows.node(slot).is_none_or(|row| row.is_fragmented_inline()) || !rows.paintable_row_is_populated(slot) {
            return 0;
        }

        // 3. Return the width of the padding edge excluding the width of any rendered scrollbar between the padding
        //    edge and the border edge, ignoring any transforms that apply to the element and its ancestors.
        // INTEROP: The result is rounded to the nearest integer rather than truncated, as browsers do.
        let padding_box = paintable_geometry::page_first_fragment_padding_box_rect(rows, slot);
        unscaled(size_of(padding_box.on_page()), effective_zoom(rows, slot))
            .round()
            .to_int()
    })
}

/// https://drafts.csswg.org/cssom-view/#dom-htmlelement-offsetwidth
/// https://drafts.csswg.org/cssom-view/#dom-htmlelement-offsetheight
pub(crate) fn offset_size(main_thread: &mut MayRunScript<'_>, element: NodeRef, metric: LayoutMetric) -> i32 {
    let is_width = metric == LayoutMetric::OffsetWidth;

    // NOTE: Ensure that layout is up-to-date before looking at metrics.
    let reason = if is_width {
        UpdateLayoutReason::HTMLElementOffsetWidth
    } else {
        UpdateLayoutReason::HTMLElementOffsetHeight
    };
    let committed = box_whose_committed_size_answers_read(main_thread, element, reason);
    let Some(host) = host_of(main_thread, element) else {
        return 0;
    };
    let layout_node = if committed.is_none() {
        layout_node(main_thread, host, element)
    } else {
        None
    };

    host.read_rows(forced_read(), false, |rows| {
        let Some(slot) = committed.or_else(|| layout_node.map(|slot| principal_box(rows, slot))) else {
            return 0;
        };

        // 1. If the element does not have any associated box return zero and terminate this algorithm.
        if !rows.paintable_row_is_populated(slot) {
            return 0;
        }

        // 2. Return the unscaled width of the axis-aligned bounding box of the border boxes of all fragments generated
        //    by the element’s principal box, ignoring any transforms that apply to the element and its ancestors.
        //
        //    If the element’s principal box is an inline-level box which was "split" by a block-level descendant, also
        //    include fragments generated by the block-level descendants, unless they are zero width or height.
        let rect = client_rects::border_box_rect_of_fragments(rows, slot);
        let size = if is_width { rect.width() } else { rect.height() };
        unscaled(size, effective_zoom(rows, slot)).round().to_int()
    })
}

/// https://drafts.csswg.org/cssom-view/#dom-htmlelement-offsetparent
fn offset_parent(main_thread: &mut MayRunScript<'_>, element: NodeRef) -> Option<NodeRef> {
    // NOTE: We have to ensure that the layout is up-to-date before querying the layout tree.
    update_layout_if_needed_for_node(main_thread, element, UpdateLayoutReason::HTMLElementOffsetParent);
    offset_parent_in_up_to_date_layout(main_thread, element)
}

/// The offsetParent of `element`, found without updating layout.
fn offset_parent_in_up_to_date_layout(main_thread: &mut MainThread<'_>, element: NodeRef) -> Option<NodeRef> {
    let host = host_of(main_thread, element)?;
    crate::html::offset_parent::offset_parent(main_thread, host, element)
}

/// https://drafts.csswg.org/cssom-view/#dom-htmlelement-offsettop
/// https://drafts.csswg.org/cssom-view/#dom-htmlelement-offsetleft
fn offset_position(main_thread: &mut MayRunScript<'_>, element: NodeRef, metric: LayoutMetric) -> i32 {
    let is_top = metric == LayoutMetric::OffsetTop;
    let coordinate_of = |point: CssPixelPoint| if is_top { point.y } else { point.x };

    // 1. If the element is the HTML body element or does not have any associated CSS layout box return zero and
    //    terminate this algorithm.
    if element.class_id().is_a(NodeClassId::HTMLBodyElement) {
        return 0;
    }

    // NOTE: Ensure that layout is up-to-date before looking at metrics.
    let reason = if is_top {
        UpdateLayoutReason::HTMLElementOffsetTop
    } else {
        UpdateLayoutReason::HTMLElementOffsetLeft
    };
    update_layout_if_needed_for_node(main_thread, element, reason);
    let Some(host) = host_of(main_thread, element) else {
        return 0;
    };
    let Some(element_box) = layout_node(main_thread, host, element) else {
        return 0;
    };
    let Some(principal) = host.read_rows(forced_read(), false, |rows| {
        let principal = principal_box(rows, element_box);
        rows.paintable_row_is_populated(principal).then_some(principal)
    }) else {
        return 0;
    };

    // 2. If the offsetParent of the element is null return the y-coordinate of the top border edge of the first CSS
    //    layout box associated with the element, relative to the initial containing block origin, ignoring any
    //    transforms that apply to the element and its ancestors, and terminate this algorithm.
    // NB: Another layout update here could remove the box found above.
    let offset_parent = offset_parent_in_up_to_date_layout(main_thread, element);
    let Some(host) = host_of(main_thread, element) else {
        return 0;
    };
    let offset_parent_is_body =
        offset_parent.is_some_and(|offset_parent| offset_parent.class_id().is_a(NodeClassId::HTMLBodyElement));
    let offset_parent_layout_node =
        offset_parent.and_then(|offset_parent| layout_node(main_thread, host, offset_parent));

    // NB: Sticky positioning and anchor scroll shifts move a box by an offset that depends on the scroll position and is
    //     resolved after layout, so it is added to the box's position separately, through the mapping of the viewport.
    let needs_scroll_dependent_offsets = host.read_rows(forced_read(), false, |rows| {
        has_sticky_or_anchor_scroll_shifted_inclusive_ancestor(rows, principal)
            || offset_parent_layout_node.is_some_and(|slot| {
                rows.paintable_row_is_populated(slot)
                    && has_sticky_or_anchor_scroll_shifted_inclusive_ancestor(rows, slot)
            })
    });
    let viewport_mapping =
        needs_scroll_dependent_offsets.then(|| viewport_mapping_of(main_thread, host, element.document()));

    host.read_rows(forced_read(), false, |rows| {
        let scroll_dependent_offset_of = |slot| {
            if !needs_scroll_dependent_offsets || !has_sticky_or_anchor_scroll_shifted_inclusive_ancestor(rows, slot) {
                return CssPixels::default();
            }
            let offset = viewport_mapping
                .as_ref()
                .map_or_else(CssPixelPoint::default, |mapping| {
                    mapping.mapping().sticky_and_anchor_scroll_offset(rows, slot)
                });
            coordinate_of(offset)
        };
        let effective_zoom = effective_zoom(rows, principal);

        // INTEROP: The result is rounded to the nearest integer rather than truncated, as browsers do.
        let border_edge_of_element = coordinate_of(
            paintable_geometry::page_first_fragment_border_box_rect(rows, principal)
                .location()
                .on_page(),
        ) + scroll_dependent_offset_of(principal);

        let Some(offset_parent_slot) = offset_parent_layout_node.filter(|&slot| rows.paintable_row_is_populated(slot))
        else {
            return unscaled(border_edge_of_element, effective_zoom).round().to_int();
        };

        // 3. Return the result of subtracting the y-coordinate of the top padding edge of the first box associated
        //    with the offsetParent of the element from the y-coordinate of the top border edge of the first box
        //    associated with the element, relative to the initial containing block origin, ignoring any transforms
        //    that apply to the element and its ancestors.

        // NOTE: We give special treatment to the body element to match other browsers.
        //       Spec bug: https://github.com/w3c/csswg-drafts/issues/10549
        let padding_edge_of_offset_parent =
            if offset_parent_is_body && !style_queries::is_positioned(rows, offset_parent_slot) {
                CssPixels::default()
            } else {
                let padding_edge = coordinate_of(
                    paintable_geometry::page_first_fragment_padding_box_rect(rows, offset_parent_slot)
                        .location()
                        .on_page(),
                );
                // NB: The first box of a table is its wrapper box, which has the captions of the table too.
                // INTEROP: The wrapper box has no borders, but most other engines leave out those of the table anyway.
                let wrapper = principal_box(rows, offset_parent_slot);
                let captions_before_table = if wrapper == offset_parent_slot {
                    CssPixels::default()
                } else {
                    let border_edge_of = |slot| {
                        coordinate_of(
                            paintable_geometry::page_first_fragment_border_box_rect(rows, slot)
                                .location()
                                .on_page(),
                        )
                    };
                    border_edge_of(offset_parent_slot) - border_edge_of(wrapper)
                };
                padding_edge - captions_before_table + scroll_dependent_offset_of(offset_parent_slot)
            };
        unscaled(border_edge_of_element - padding_edge_of_offset_parent, effective_zoom)
            .round()
            .to_int()
    })
}

/// https://drafts.csswg.org/cssom-view/#normalize-non-finite-values
pub fn normalize_non_finite_values(value: f64) -> f64 {
    // When asked to normalize non-finite values for a value x, if x is one of the three special floating point literal
    // values (Infinity, -Infinity or NaN), then x must be changed to the value 0. [WEBIDL]
    if value.is_finite() { value } else { 0.0 }
}

/// Resolves the promise with undefined, if there is one.
fn resolve_promise(main_thread: &mut MayRunScript<'_>, promise: Option<PromiseRef>) {
    if let Some(promise) = promise {
        (promise::hooks().resolve.get(main_thread))(promise);
    }
}

/// Invokes scroll() on the window of the document of `element` with `x`, `y` and `behavior` as options, and resolves
/// `promise` with the promise that returns.
fn scroll_window(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    x: f64,
    y: f64,
    behavior: ScrollBehavior,
    relative_displacement: Option<CssPixelPoint>,
    promise: Option<PromiseRef>,
) {
    let window = element.document().window().expect("a scrolled document has a window");
    (scroll_hooks::hooks().scroll_window.get(main_thread))(
        window.cell(),
        x,
        y,
        behavior,
        relative_displacement,
        promise,
    );
}

/// The element whose box scrolls for the scrolling members of `element`.
/// INTEROP: The text of a text field scrolls in a box inside the field, which other engines scroll for the field's
///          scrollTop, scrollLeft, scroll(), scrollTo() and scrollBy().
fn element_for_scrolling(main_thread: &mut MayRunScript<'_>, element: NodeRef) -> NodeRef {
    if element.class_id() != NodeClassId::HTMLInputElement {
        return element;
    }
    // NB: A field makes the box its text is in as layout is brought up to date for it.
    update_layout_if_needed_for_node(main_thread, element, UpdateLayoutReason::ElementScrollLeft);
    input_shadow_tree::inner_text_element(element).unwrap_or(element)
}

/// The host and row of the scrolling box of `element`, its effective zoom and whether it has a committed box, or none if
/// the element does not have an associated box, or the box is not a scroll container.
fn scroll_container_of<'a>(
    main_thread: &'a MainThread<'_>,
    element: NodeRef,
) -> Option<(&'a DocumentHost, NodeSlotId, f64, bool)> {
    let host = host_of(main_thread, element)?;
    let slot = layout_node(main_thread, host, element)?;
    let (slot, effective_zoom, has_committed_box) = host.read_rows(forced_read(), false, |rows| {
        let scrolling_slot = rows.fieldset_scroll_box(slot).unwrap_or(slot);
        style_queries::is_scroll_container(rows, scrolling_slot).then(|| {
            (
                scrolling_slot,
                effective_zoom(rows, slot),
                rows.paintable_row_is_populated(scrolling_slot),
            )
        })
    })?;
    Some((host, slot, effective_zoom, has_committed_box))
}

/// The scroll offset of the scrolling box of `element` and its effective zoom, or none if the element does not have an
/// associated box, or the box is not a scroll container.
fn scrolling_box_of(main_thread: &MainThread<'_>, element: NodeRef) -> Option<(CssPixelPoint, f64)> {
    let (host, slot, effective_zoom, has_committed_box) = scroll_container_of(main_thread, element)?;
    let scroll_offset = if has_committed_box {
        host.ask(forced_read(), |state| state.arena_mut().row_scroll_offset(slot))
    } else {
        CssPixelPoint::default()
    };
    Some((scroll_offset, effective_zoom))
}

/// https://drafts.csswg.org/cssom-view/#dom-element-scrolltop
/// https://drafts.csswg.org/cssom-view/#dom-element-scrollleft
pub(crate) fn set_scroll_position(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    metric: LayoutMetric,
    value: f64,
) {
    let element = element_for_scrolling(main_thread, element);
    let is_top = metric == LayoutMetric::ScrollTop;

    // 1. Let y be the given value.
    // 2. Normalize non-finite values for y.
    let value = normalize_non_finite_values(value);

    // 3. Let document be the element’s node document.
    let document = element.document();

    // 4. If document is not the active document, terminate these steps.
    if !is_active(document) {
        return;
    }

    // 5. Let window be the value of document’s defaultView attribute.
    // FIXME: The specification expects defaultView to be a Window object, but defaultView actually returns a
    //        WindowProxy object.
    // 6. If window is null, terminate these steps.
    if document.window().is_none() {
        return;
    }

    // 7. If the element is the root element and document is in quirks mode, terminate these steps.
    let (is_root, is_body) = root_and_body(element);
    let in_quirks_mode = document.read(main_thread).document_core().in_quirks_mode();
    if is_root && in_quirks_mode {
        return;
    }

    // NB: The other coordinate that scroll() on window is invoked with is scrollX or scrollY on window.
    let scroll_window_to = |main_thread: &mut MayRunScript<'_>| {
        let viewport = viewport_rect(document);
        let (x, y) = if is_top {
            (viewport.x.to_double(), value)
        } else {
            (value, viewport.y.to_double())
        };
        scroll_window(main_thread, element, x, y, ScrollBehavior::Auto, None, None);
    };

    // 8. If the element is the root element invoke scroll() on window with scrollX on window as first argument and y
    //    as second argument, and terminate these steps.
    if is_root {
        scroll_window_to(main_thread);
        return;
    }

    // NOTE: Ensure that layout is up-to-date before looking at metrics or scrolling the page.
    let reason = if is_top {
        UpdateLayoutReason::ElementSetScrollTop
    } else {
        UpdateLayoutReason::ElementSetScrollLeft
    };
    update_layout(main_thread, document, reason);
    lay_out_skipped_contents_for_read(main_thread, document, [element], reason);

    // 9. If the element is the body element, document is in quirks mode, and the element is not potentially
    //    scrollable, invoke scroll() on window with scrollX as first argument and y as second argument, and terminate
    //    these steps.
    if is_body && in_quirks_mode {
        // NB: Finding out whether the element is potentially scrollable can update layout, which can scroll the
        //     viewport, so the scroll position of the window is read after it.
        if !is_potentially_scrollable(main_thread, element) {
            scroll_window_to(main_thread);
            return;
        }
    }

    // 10. If the element does not have any associated box, the element has no associated scrolling box, or the element
    //     has no overflow, terminate these steps.
    // FIXME: or the element has no overflow.
    let Some((mut scroll_offset, effective_zoom)) = scrolling_box_of(main_thread, element) else {
        return;
    };

    // 11. Scroll the element to scrollLeft,y, with the scroll behavior being "auto".
    // NB: The value is unscaled, as scrollTop answers it.
    let scaled = CssPixels::nearest_value_for(value * effective_zoom);
    if is_top {
        scroll_offset.y = scaled;
    } else {
        scroll_offset.x = scaled;
    }
    (scroll_hooks::hooks().perform_a_scroll.get(main_thread))(
        element.cell(),
        scroll_offset,
        ScrollBehavior::Auto,
        None,
        None,
    );
}

/// The members of ScrollToOptions that scroll() and scrollBy() read.
/// https://drafts.csswg.org/cssom-view/#dictdef-scrolltooptions
#[derive(Clone, Copy, Debug, Default)]
pub struct ScrollToOptions {
    pub left: Option<f64>,
    pub top: Option<f64>,
    pub behavior: ScrollBehavior,
}

/// https://drafts.csswg.org/cssom-view/#dom-element-scroll
fn scroll(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    options: ScrollToOptions,
    promise: Option<PromiseRef>,
    relative_displacement: Option<CssPixelPoint>,
) {
    let element = element_for_scrolling(main_thread, element);
    // 1. If invoked with one argument, follow these substeps:
    //     1. Let options be the argument.
    //     2. Normalize non-finite values for left and top dictionary members of options, if present.
    //     3. Let x be the value of the left dictionary member of options, if present, or the element’s current scroll
    //        position on the x axis otherwise.
    //     4. Let y be the value of the top dictionary member of options, if present, or the element’s current scroll
    //        position on the y axis otherwise.
    let x = options.left.map_or_else(
        || scroll_position(main_thread, element, LayoutMetric::ScrollLeft),
        normalize_non_finite_values,
    );
    let y = options.top.map_or_else(
        || scroll_position(main_thread, element, LayoutMetric::ScrollTop),
        normalize_non_finite_values,
    );

    // 3. Let document be the element’s node document.
    let document = element.document();

    // 4. If document is not the active document, return a resolved Promise and abort the remaining steps.
    if !is_active(document) {
        resolve_promise(main_thread, promise);
        return;
    }

    // 5. Let window be the value of document’s defaultView attribute.
    // FIXME: The specification expects defaultView to be a Window object, but defaultView actually returns a
    //        WindowProxy object.
    // 6. If window is null, return a resolved Promise and abort the remaining steps.
    if document.window().is_none() {
        resolve_promise(main_thread, promise);
        return;
    }

    // 7. If the element is the root element and document is in quirks mode, return a resolved Promise and abort the
    //    remaining steps.
    let (is_root, is_body) = root_and_body(element);
    let in_quirks_mode = document.read(main_thread).document_core().in_quirks_mode();
    if is_root && in_quirks_mode {
        resolve_promise(main_thread, promise);
        return;
    }

    // OPTIMIZATION: Scrolling an unscrolled element to (0, 0) is a no-op as long as the element is not eligible to be
    //               the Document.scrollingElement.
    if x == 0.0
        && y == 0.0
        && !is_body
        && !is_root
        && element_scroll_offset(element).is_zero()
        && stays_at_scroll_origin(main_thread, element)
    {
        resolve_promise(main_thread, promise);
        return;
    }

    // NB: Ensure that layout is up-to-date before looking at metrics.
    update_layout(main_thread, document, UpdateLayoutReason::ElementScroll);
    lay_out_skipped_contents_for_read(main_thread, document, [element], UpdateLayoutReason::ElementScroll);

    // 8. If the element is the root element, return the Promise returned by scroll() on window after the method is
    //    invoked with scrollX on window as first argument and y as second argument, and abort the remaining steps.
    // 9. If the element is the body element, document is in quirks mode, and the element is not potentially
    //    scrollable, return the Promise returned by scroll() on window after the method is invoked with options as the
    //    only argument, and abort the remaining steps.
    // INTEROP: The scroll of the root element keeps the behavior dictionary member of options too.
    if is_root || (is_body && in_quirks_mode && !is_potentially_scrollable(main_thread, element)) {
        scroll_window(
            main_thread,
            element,
            x,
            y,
            options.behavior,
            relative_displacement,
            promise,
        );
        return;
    }

    // 10. If the element does not have any associated box, the element has no associated scrolling box, or the element
    //     has no overflow, return a resolved Promise and abort the remaining steps.
    // FIXME: or the element has no overflow
    let Some((_, _, zoom, _)) = scroll_container_of(main_thread, element) else {
        resolve_promise(main_thread, promise);
        return;
    };

    // 11. Scroll the element to x,y, with the scroll behavior being the value of the behavior dictionary member of
    //     options. Let scrollPromise be the Promise returned from this step.
    // NB: The position is unscaled, as scrollLeft and scrollTop answer it.
    let relative_displacement = relative_displacement.map(|displacement| {
        if zoom == 1.0 {
            return displacement;
        }
        CssPixelPoint::new(
            CssPixels::nearest_value_for(displacement.x.to_double() * zoom),
            CssPixels::nearest_value_for(displacement.y.to_double() * zoom),
        )
    });
    let position = CssPixelPoint::new(
        CssPixels::nearest_value_for(x * zoom),
        CssPixels::nearest_value_for(y * zoom),
    );
    (scroll_hooks::hooks().perform_a_scroll.get(main_thread))(
        element.cell(),
        position,
        options.behavior,
        relative_displacement,
        promise,
    );
}

/// https://drafts.csswg.org/cssom-view/#dom-element-scrollby
fn scroll_by(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    options: ScrollToOptions,
    promise: Option<PromiseRef>,
) {
    let element = element_for_scrolling(main_thread, element);
    // 1. If invoked with one argument, follow these substeps:
    //    1. Let options be the argument.
    //    2. Normalize non-finite values for left and top dictionary members of options, if present.
    let left = options.left.map_or(0.0, normalize_non_finite_values);
    let top = options.top.map_or(0.0, normalize_non_finite_values);

    // 3. Add the value of scrollLeft to the left dictionary member.
    let scroll_left = scroll_position(main_thread, element, LayoutMetric::ScrollLeft) + left;

    // 4. Add the value of scrollTop to the top dictionary member.
    let scroll_top = scroll_position(main_thread, element, LayoutMetric::ScrollTop) + top;

    // 5. Return the Promise returned by scroll() after the method is invoked with options as the only argument.
    let relative_displacement =
        CssPixelPoint::new(CssPixels::nearest_value_for(left), CssPixels::nearest_value_for(top));
    let options = ScrollToOptions {
        left: Some(scroll_left),
        top: Some(scroll_top),
        ..options
    };
    scroll(main_thread, element, options, promise, Some(relative_displacement));
}

/// Which of the scrolling methods of an element [`element_scroll`] runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElementScroll {
    Scroll,
    ScrollBy,
}

/// Runs scroll() or scrollBy() on `element` with `options`, and resolves `promise` as the method's promise.
/// https://drafts.csswg.org/cssom-view/#dom-element-scroll
/// https://drafts.csswg.org/cssom-view/#dom-element-scrollby
pub fn element_scroll(
    cx: impl OnMainThread,
    element: &NodeCell,
    method: ElementScroll,
    options: ScrollToOptions,
    promise: Option<PromiseRef>,
) {
    let (mut main_thread, element) = crate::dom::bindings::may_run_script_and_node(cx, element);
    match method {
        ElementScroll::Scroll => scroll(&mut main_thread, element, options, promise, None),
        ElementScroll::ScrollBy => scroll_by(&mut main_thread, element, options, promise),
    }
}

/// Sets scrollTop or scrollLeft, as `metric` names, of `element` to `value`.
/// https://drafts.csswg.org/cssom-view/#dom-element-scrolltop
/// https://drafts.csswg.org/cssom-view/#dom-element-scrollleft
pub fn element_set_scroll_position(cx: impl OnMainThread, element: &NodeCell, metric: LayoutMetric, value: f64) {
    assert!(matches!(metric, LayoutMetric::ScrollTop | LayoutMetric::ScrollLeft));
    let (mut main_thread, element) = crate::dom::bindings::may_run_script_and_node(cx, element);
    set_scroll_position(&mut main_thread, element, metric, value);
}

/// The member `metric` of `element`, an HTML element for the members of HTMLElement.
pub fn element_layout_metric(cx: impl OnMainThread, element: &NodeCell, metric: LayoutMetric) -> f64 {
    let (mut main_thread, element) = crate::dom::bindings::may_run_script_and_node(cx, element);
    match metric {
        LayoutMetric::ScrollTop | LayoutMetric::ScrollLeft => scroll_position(&mut main_thread, element, metric),
        LayoutMetric::ScrollWidth | LayoutMetric::ScrollHeight => {
            f64::from(scroll_size(&mut main_thread, element, metric))
        }
        LayoutMetric::ClientTop | LayoutMetric::ClientLeft => {
            f64::from(client_position(&mut main_thread, element, metric))
        }
        LayoutMetric::ClientWidth | LayoutMetric::ClientHeight => {
            f64::from(client_size(&mut main_thread, element, metric))
        }
        LayoutMetric::OffsetTop | LayoutMetric::OffsetLeft => {
            f64::from(offset_position(&mut main_thread, element, metric))
        }
        LayoutMetric::OffsetWidth | LayoutMetric::OffsetHeight => {
            f64::from(offset_size(&mut main_thread, element, metric))
        }
        LayoutMetric::HTMLImageElementX | LayoutMetric::HTMLImageElementY => {
            f64::from(image_position(&mut main_thread, element, metric))
        }
    }
}

/// The style of `element`, brought up to date without layout.
fn updated_style<'a>(main_thread: &'a mut MayRunScript<'_>, element: NodeRef) -> Option<ComputedValuesView<'a>> {
    let target = AbstractElement::of_element(element);
    update_style_for_element(main_thread, target, FfiStyleUpdateMode::OnlyIfNeeded);
    Some(target.installed_style(main_thread)?.computed_values())
}

/// Whether the CSS layout box of an element that has one is inline, or is the wrapper box of a table, which has the
/// borders of the table inside it. A replaced element has neither, whatever its display is.
fn has_inline_or_table_wrapper_box(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    display: FfiDisplay,
    metric: LayoutMetric,
) -> bool {
    let is_inline = display.is_inline_outside() && display.is_flow_inside();
    if !is_inline && !display.is_table_inside() {
        return false;
    }
    let reason = if metric == LayoutMetric::ClientTop {
        UpdateLayoutReason::ElementClientHeight
    } else {
        UpdateLayoutReason::ElementClientWidth
    };
    update_layout_if_needed_for_node(main_thread, element, reason);
    let Some(host) = host_of(main_thread, element) else {
        return true;
    };
    let Some(row) = layout_node(main_thread, host, element) else {
        return true;
    };
    let identities = host.row_identities(forced_read());
    if !identities.row_facts(row).is_some_and(|facts| kind_is_box(facts.kind)) {
        return true;
    }
    // NB: An inline list item has a box of its own kind, but is laid out as an inline box.
    let is_replaced_element = identities.identity_flags(row) & NodeFlag::IsReplacedElement as u32 != 0;
    !is_replaced_element && (!is_inline || display.is_list_item())
}

/// https://drafts.csswg.org/cssom-view/#dom-element-clienttop
/// https://drafts.csswg.org/cssom-view/#dom-element-clientleft
fn client_position(main_thread: &mut MayRunScript<'_>, element: NodeRef, metric: LayoutMetric) -> i32 {
    // NOTE: We only need style information here, not layout metrics.
    // 1. If the element has no associated CSS layout box or if the CSS layout box is inline, return zero.
    let Some(style) = updated_style(main_thread, element) else {
        return 0;
    };
    let display = style.display();
    if display.is_none()
        || display.is_contents()
        || has_inline_or_table_wrapper_box(main_thread, element, display, metric)
    {
        return 0;
    }
    // NB: Asking for the box can update the layout, which can give the element another style.
    let Some(style) = AbstractElement::of_element(element).installed_style(main_thread) else {
        return 0;
    };
    let style = style.computed_values();

    // 2. Return the computed value of the border-top-width (border-left-width) property plus the height (width) of any
    //    scrollbar rendered between the top (left) padding edge and the top (left) border edge, ignoring any transforms
    //    that apply to the element and its ancestors.
    let border = if metric == LayoutMetric::ClientTop {
        &style.border().border_top
    } else {
        &style.border().border_left
    };
    if border.width == CssPixels::default() || matches!(border.line_style, line_style::NONE | line_style::HIDDEN) {
        return 0;
    }
    let client_position = unscaled(border.width, f64::from(style.effective_zoom())).to_int();
    // NB: The element has no box either where a display: none ancestor hides it, which its own style does not tell.
    if has_inclusive_ancestor_hidden_by_display_none(main_thread, element) {
        return 0;
    }
    client_position
}

/// https://drafts.csswg.org/cssom-view/#dom-element-currentcsszoom
pub fn element_current_css_zoom(cx: impl OnMainThread, element: &NodeCell) -> f64 {
    let (mut main_thread, element) = crate::dom::bindings::may_run_script_and_node(cx, element);
    // The currentCSSZoom attribute must return the effective zoom of the element, or 1.0 if the element isn't being
    // rendered.
    let zoom = updated_style(&mut main_thread, element)
        .filter(|style| !style.display().is_none())
        .map(|style| f64::from(style.effective_zoom()));
    // NB: Nor is it rendered where a display: none ancestor hides it, which its own style does not tell.
    zoom.filter(|_| !has_inclusive_ancestor_hidden_by_display_none(&main_thread, element))
        .unwrap_or(1.0)
}

/// https://drafts.csswg.org/cssom-view/#dom-htmlimageelement-x
/// https://drafts.csswg.org/cssom-view/#dom-htmlimageelement-y
fn image_position(main_thread: &mut MayRunScript<'_>, element: NodeRef, metric: LayoutMetric) -> i32 {
    let is_x = metric == LayoutMetric::HTMLImageElementX;
    // The x attribute, on getting, must return the scaled x-coordinate of the left border edge of the first box
    // associated with the element, relative to the initial containing block origin, ignoring any transforms that apply
    // to the element and its ancestors, or zero if there is no box.
    // The y attribute, on getting, must return the scaled y-coordinate of the top border edge of the first box
    // associated with the element, relative to the initial containing block origin, ignoring any transforms that apply
    // to the element and its ancestors, or zero if there is no box.
    let reason = if is_x {
        UpdateLayoutReason::HTMLImageElementX
    } else {
        UpdateLayoutReason::HTMLImageElementY
    };
    update_layout_if_needed_for_node(main_thread, element, reason);
    let Some(host) = host_of(main_thread, element) else {
        return 0;
    };
    let Some(slot) = layout_node(main_thread, host, element)
        .filter(|&slot| host.read_rows(forced_read(), false, |rows| rows.paintable_row_is_populated(slot)))
    else {
        return 0;
    };
    // INTEROP: Scrolling the document moves the result like scrolling any other scroll container does, rather than
    //          leaving it relative to the initial containing block origin.
    let document = element.document();
    let mapping = node_navigable(document).is_some().then(|| {
        let read = host.begun_read_of_script_call(forced_read());
        let device_pixels_per_css_pixel = page_scales(document).device_pixels_per_css_pixel;
        resolved_viewport_mapping(main_thread, host, read, device_pixels_per_css_pixel as f32)
    });
    host.read_rows(forced_read(), false, |rows| {
        let offset = mapping.as_ref().map_or_else(CssPixelPoint::default, |mapping| {
            mapping.mapping().offset_to_viewport_ignoring_transforms(rows, slot)
        });
        let origin = paintable_geometry::page_first_fragment_border_box_rect(rows, slot)
            .location()
            .on_page();
        let coordinate = if is_x { origin.x + offset.x } else { origin.y + offset.y };
        coordinate.to_int()
    })
}

/// The offsetParent of `element`, an HTML element, or null.
/// https://drafts.csswg.org/cssom-view/#dom-htmlelement-offsetparent
///
/// # Safety
///
/// The element must be live.
pub unsafe fn html_element_offset_parent(cx: impl OnMainThread, element: &NodeCell) -> Option<&NodeCell> {
    let (mut main_thread, element_ref) = crate::dom::bindings::may_run_script_and_node(cx, element);
    offset_parent(&mut main_thread, element_ref)
        // SAFETY: The offset parent is a flat tree ancestor of the element, which keeps it alive.
        .map(|offset_parent| unsafe { &*core::ptr::from_ref(offset_parent.cell()) })
}

/// The scrollParent of `element`, an HTML element, or null.
/// https://drafts.csswg.org/cssom-view/#dom-htmlelement-scrollparent
pub fn html_element_scroll_parent(cx: impl OnMainThread, element: &NodeCell) -> Option<NodeRef> {
    let (mut main_thread, element) = crate::dom::bindings::may_run_script_and_node(cx, element);
    // NOTE: We have to ensure that the layout is up-to-date before querying the layout tree.
    update_layout_if_needed_for_node(&mut main_thread, element, UpdateLayoutReason::HTMLElementScrollParent);
    let host = host_of(&main_thread, element)?;
    crate::html::offset_parent::scroll_parent(&main_thread, host, element)
}

/// The member `metric` of `element`, an HTML element for the members of HTMLElement, for C++.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_element_layout_metric(element: &NodeCell, metric: LayoutMetric) -> f64 {
    // SAFETY: Guaranteed by the caller.
    unsafe { element_layout_metric(crate::dom::bindings::OnMainThreadByContract::new(), element, metric) }
}

/// Answers `query` of the boxes of `element` that getClientRects() reads, with the mapping of the viewport it reads them
/// through and the scroll offset of the viewport to move the rects it answers back by, or `R::default()` for an
/// element without a box or outside a navigable. A query that `maps_svg_transforms_itself` can get a mapping that leaves
/// out the transforms of SVG boxes.
fn query_client_rects<R: Default>(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    maps_svg_transforms_itself: bool,
    query: impl Fn(&crate::painting::paint_read::PaintSource<'_>, NodeSlotId, &ViewportMapping<'_>, CssPixelPoint) -> R,
) -> R {
    let element = AbstractElement::of_element(element);
    query_client_rects_of_abstract_element(main_thread, element, maps_svg_transforms_itself, query)
}

/// As [`query_client_rects`], of the boxes of an element or a pseudo-element.
fn query_client_rects_of_abstract_element<R: Default>(
    main_thread: &mut MayRunScript<'_>,
    abstract_element: AbstractElement,
    maps_svg_transforms_itself: bool,
    query: impl Fn(&crate::painting::paint_read::PaintSource<'_>, NodeSlotId, &ViewportMapping<'_>, CssPixelPoint) -> R,
) -> R {
    let element = abstract_element.element;
    let document = element.document();
    if node_navigable(document).is_none() {
        return R::default();
    }
    // NOTE: Ensure that layout is up-to-date before looking at metrics.
    let committed = if abstract_element.pseudo_element.is_none() && maps_svg_transforms_itself {
        box_whose_committed_rect_answers_read(main_thread, element)
    } else {
        update_layout_if_needed_for_node(main_thread, element, UpdateLayoutReason::ElementGetClientRects);
        None
    };
    let Some(host) = host_of(main_thread, element) else {
        return R::default();
    };
    // NB: No box but the viewport transforms or scrolls a box whose committed rect holds, so its rects need no visual
    //     context.
    if let Some((slot, take_off)) = committed {
        return host.read_rows(forced_read(), false, |rows| {
            query(rows, slot, &ViewportMapping::default(), take_off)
        });
    }

    // 1. If the element on which it was invoked does not have an associated layout box return an empty DOMRectList
    //    object and stop this algorithm.
    // INTEROP: For a table, the spec lists the table box and its caption boxes separately. Chrome reports the table
    //          wrapper box, which is their union.
    let Some(element_box) = layout_node_of_abstract_element(main_thread, host, abstract_element) else {
        return R::default();
    };
    let viewport_scroll_offset_is_zero = viewport_scroll_offset(document).is_zero();
    let visual_contexts_need_update =
        document.cpp_flags().has_layout_box() && host.paint_preparation().visual_contexts_need_update.get();
    // OPTIMIZATION: If the rects need no mapping, read them from the rows we already have.
    let principal = match host.read_rows(forced_read(), false, |rows| {
        let principal = principal_box(rows, element_box);
        if !document.cpp_flags().is_rendered()
            || (maps_svg_transforms_itself
                && visual_contexts_need_update
                && client_rects::can_compute_client_rects_without_visual_context_update(
                    rows,
                    principal,
                    viewport_scroll_offset_is_zero,
                ))
        {
            return ControlFlow::Break(query(
                rows,
                principal,
                &ViewportMapping::default(),
                CssPixelPoint::default(),
            ));
        }
        ControlFlow::Continue(principal)
    }) {
        ControlFlow::Break(rects) => return rects,
        ControlFlow::Continue(principal) => principal,
    };

    // NB: Resolving the viewport mapping can publish new rows.
    let read = host.begun_read_of_script_call(forced_read());
    let viewport_mapping = resolved_viewport_mapping(
        main_thread,
        host,
        read,
        page_scales(document).device_pixels_per_css_pixel as f32,
    );
    host.read_rows(forced_read(), false, |rows| {
        query(rows, principal, &viewport_mapping.mapping(), CssPixelPoint::default())
    })
}

/// https://drafts.csswg.org/cssom-view/#dom-element-getclientrects
pub(crate) fn client_rects_of(main_thread: &mut MayRunScript<'_>, element: NodeRef) -> Vec<CssPixelRect> {
    query_client_rects(main_thread, element, true, |rows, slot, viewport_mapping, take_off| {
        let mut rects = Vec::new();
        client_rects::for_each_client_rect(rows, slot, viewport_mapping, |rect| {
            rects.push(rect.translated(-take_off.x, -take_off.y));
        });
        rects
    })
}

/// https://drafts.csswg.org/cssom-view/#dom-element-getboundingclientrect
pub(crate) fn bounding_client_rect_of(main_thread: &mut MayRunScript<'_>, element: NodeRef) -> CssPixelRect {
    // 1. Let list be the result of invoking getClientRects() on element.
    query_client_rects(main_thread, element, true, |rows, slot, viewport_mapping, take_off| {
        client_rects::bounding_client_rect(rows, slot, viewport_mapping).translated(-take_off.x, -take_off.y)
    })
}

/// The rect that getBoundingClientRect() answers for `element`, but as of the last layout, which this does not bring up
/// to date. It is empty for an element without a box.
pub(crate) fn bounding_client_rect_as_last_laid_out(main_thread: &MainThread<'_>, element: NodeRef) -> CssPixelRect {
    let Some(host) = host_of(main_thread, element) else {
        return CssPixelRect::default();
    };
    let Some(slot) = layout_node(main_thread, host, element) else {
        return CssPixelRect::default();
    };
    let viewport_mapping = viewport_mapping_of(main_thread, host, element.document());
    host.read_rows(forced_read(), false, |rows| {
        client_rects::bounding_client_rect(rows, principal_box(rows, slot), &viewport_mapping.mapping())
    })
}

/// The matrix that maps the border box of `element`, or of its `pseudo_element`, from the origin of the viewport to where the element shows in the
/// viewport, with the transforms that apply to it and its ancestors, in CSS pixels, row by row, or none where the
/// element has no box.
pub fn border_box_transform_to_viewport(
    cx: impl OnMainThread,
    element: &NodeCell,
    pseudo_element: Option<u8>,
) -> Option<[[f32; 4]; 4]> {
    let (mut main_thread, element) = crate::dom::bindings::may_run_script_and_node(cx, element);
    query_client_rects_of_abstract_element(
        &mut main_thread,
        AbstractElement {
            element,
            pseudo_element,
        },
        false,
        |rows, slot, viewport_mapping, take_off| {
            let border_box = paintable_geometry::page_border_box_rect(rows, slot).on_page();
            let mut translation = libgfx_rust::FloatMatrix4x4::identity();
            translation.elements[0][3] = (border_box.x - take_off.x).to_float();
            translation.elements[1][3] = (border_box.y - take_off.y).to_float();
            let to_viewport = viewport_mapping.css_matrix_to_viewport(rows, slot, ViewportSpace::LayoutViewport);
            Some(to_viewport.multiplied(translation).elements)
        },
    )
}

/// The size of the border box of the principal box of `element`, or of its `pseudo_element`, before its transforms.
pub fn border_box_size(cx: impl OnMainThread, element: &NodeCell, pseudo_element: Option<u8>) -> CssPixelSize {
    let (mut main_thread, element) = crate::dom::bindings::may_run_script_and_node(cx, element);
    let element = AbstractElement {
        element,
        pseudo_element,
    };
    query_client_rects_of_abstract_element(&mut main_thread, element, true, |rows, slot, _, _| {
        paintable_geometry::page_border_box_rect(rows, slot).on_page().size()
    })
}

/// The rects that getClientRects() answers for `element`.
/// https://drafts.csswg.org/cssom-view/#dom-element-getclientrects
pub fn element_client_rects(cx: impl OnMainThread, element: &NodeCell) -> Vec<CssPixelRect> {
    let (mut main_thread, element) = crate::dom::bindings::may_run_script_and_node(cx, element);
    client_rects_of(&mut main_thread, element)
}

/// The rect that getBoundingClientRect() answers for `element`.
/// https://drafts.csswg.org/cssom-view/#dom-element-getboundingclientrect
pub fn element_bounding_client_rect(cx: impl OnMainThread, element: &NodeCell) -> CssPixelRect {
    let (mut main_thread, element) = crate::dom::bindings::may_run_script_and_node(cx, element);
    bounding_client_rect_of(&mut main_thread, element)
}

/// How far the padding box of `element` is from its border box at the left and the top, as of layout that is up to date,
/// or nothing where its box was not laid out.
pub fn element_border_offset(cx: impl OnMainThread, element: &NodeCell) -> CssPixelPoint {
    let (main_thread, element) = crate::dom::bindings::main_thread_and_node(cx, element);
    let host = host_of(&main_thread, element);
    let Some((host, slot)) = host.and_then(|host| Some((host, layout_node(&main_thread, host, element)?))) else {
        return CssPixelPoint::default();
    };
    host.read_rows(forced_read(), false, |rows| {
        if !rows.paintable_row_is_populated(slot) {
            return CssPixelPoint::default();
        }
        let (_, _, border) = crate::painting::paintable_geometry::unbroken_box_model(rows, slot);
        CssPixelPoint::new(border.left, border.top)
    })
}

/// The rect that getBoundingClientRect() answers for `element`, for C++.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_element_bounding_client_rect(element: &NodeCell, out: &mut FfiCssPixelRect) {
    // SAFETY: Guaranteed by the caller.
    *out = unsafe { element_bounding_client_rect(crate::dom::bindings::OnMainThreadByContract::new(), element) }.into();
}

/// Whether the rectangle that getBoundingClientRect() answers for `element` contains the point (`x`, `y`), in the
/// coordinates of the viewport.
/// https://drafts.csswg.org/cssom-view-1/#dom-element-getboundingclientrect
pub(crate) fn bounding_client_rect_contains(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    x: f64,
    y: f64,
) -> bool {
    let rect = bounding_client_rect_of(main_thread, element);
    // NB: The rect contains the points of its left and top edges, but not those of its right and bottom edges.
    let (left, top) = (rect.x.to_double(), rect.y.to_double());
    let (right, bottom) = (left + rect.width.to_double(), top + rect.height.to_double());
    x >= left && x < right && y >= top && y < bottom
}

/// A rectangle that getClientRects() of a range answers, in the coordinates of the viewport.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ClientRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl ClientRect {
    fn of(rect: CssPixelRect) -> Self {
        Self {
            x: rect.x.to_double(),
            y: rect.y.to_double(),
            width: rect.width.to_double(),
            height: rect.height.to_double(),
        }
    }

    /// The rect as single-precision floats hold it.
    fn rounded_to_float(self) -> Self {
        let round = |value: f64| f64::from(value as f32);
        Self {
            x: round(self.x),
            y: round(self.y),
            width: round(self.width),
            height: round(self.height),
        }
    }

    fn is_empty(self) -> bool {
        self.width <= 0.0 || self.height <= 0.0
    }

    /// The smallest rect that contains this rect and `other`, or the one of them that is not empty.
    fn united(self, other: Self) -> Self {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        let left = self.x.min(other.x);
        let top = self.y.min(other.y);
        let right = (self.x + self.width).max(other.x + other.width);
        let bottom = (self.y + self.height).max(other.y + other.height);
        Self {
            x: left,
            y: top,
            width: right - left,
            height: bottom - top,
        }
    }
}

/// The node after `node` and its descendants in tree order.
pub(crate) fn next_after_subtree(node: NodeRef) -> Option<NodeRef> {
    core::iter::successors(Some(node), |node| node.parent()).find_map(|node| node.next_sibling())
}

/// The node after `node` in tree order.
pub(crate) fn next_in_pre_order(node: NodeRef) -> Option<NodeRef> {
    node.first_child().or_else(|| next_after_subtree(node))
}

/// The child of `node` at `index`, if it has one.
fn child_at_index(node: NodeRef, index: u32) -> Option<NodeRef> {
    node.children().nth(index as usize)
}

/// The first node in tree order that a range from `start` to `end` includes, and the first one that follows the range.
pub(crate) fn first_and_stop_node_of_range(
    (start_container, start_offset): (NodeRef, u32),
    (end_container, end_offset): (NodeRef, u32),
) -> (Option<NodeRef>, Option<NodeRef>) {
    let start_node = if start_container.class_id().is_a(NodeClassId::Text) {
        Some(start_container)
    } else if let Some(start_child) = child_at_index(start_container, start_offset) {
        Some(start_child)
    } else if start_container.last_child().is_some() {
        next_after_subtree(start_container)
    } else {
        next_in_pre_order(start_container)
    };

    // The first node in tree order that follows the range. An element end offset counts children, so every
    // descendant of the children before it is inside the range.
    let stop_node = if matches!(
        end_container.node_type(),
        NodeType::TEXT_NODE
            | NodeType::CDATA_SECTION_NODE
            | NodeType::PROCESSING_INSTRUCTION_NODE
            | NodeType::COMMENT_NODE
    ) {
        next_in_pre_order(end_container)
    } else if let Some(end_child) = child_at_index(end_container, end_offset) {
        Some(end_child)
    } else {
        next_after_subtree(end_container)
    };
    (start_node, stop_node)
}

/// https://drafts.csswg.org/cssom-view/#dom-range-getclientrects
fn range_client_rects(main_thread: &mut MayRunScript<'_>, range: &RangeCell) -> Vec<ClientRect> {
    let start_container = NodeRef::from(range_boundary_points(main_thread, range).0.0);

    // 1. return an empty DOMRectList object if the range is not in the document
    let document = start_container.document();
    if node_navigable(document).is_none() {
        return Vec::new();
    }
    update_layout(main_thread, document, UpdateLayoutReason::RangeGetClientRects);
    let ((start_container, start_offset), (end_container, end_offset)) = range_boundary_points(main_thread, range);
    let (start_container, end_container) = (NodeRef::from(start_container), NodeRef::from(end_container));
    lay_out_skipped_contents_for_read(
        main_thread,
        document,
        nodes_touched_by_range((start_container, start_offset), (end_container, end_offset)),
        UpdateLayoutReason::RangeGetClientRects,
    );
    let mut rects = Vec::new();
    let mut viewport_mapping = None;

    // 2. Iterate the node included in Range
    let (start_node, stop_node) =
        first_and_stop_node_of_range((start_container, start_offset), (end_container, end_offset));

    let mut node = start_node;
    while let Some(current) = node.filter(|&node| Some(node) != stop_node) {
        node = next_in_pre_order(current);

        // NB: Only a boundary point's own container is partially selected. The offsets of an element container
        //     count children, so the child nodes they select are selected in full.
        let selection_state = match (current == start_container, current == end_container) {
            (true, true) => SELECTION_STATE_START_AND_END,
            (true, false) => SELECTION_STATE_START,
            (false, true) => SELECTION_STATE_END,
            (false, false) => SELECTION_STATE_FULL,
        };

        if current.is_element() {
            // 1. For each element selected by the range, whose parent is not selected by the range, include the border
            //    areas returned by invoking getClientRects() on the element.
            let contains = |node: NodeRef| range_contains_node(main_thread, range, node.read(main_thread));
            let is_outermost_contained = contains(current) && current.parent().is_none_or(|parent| !contains(parent));
            if is_outermost_contained {
                rects.extend(client_rects_of(main_thread, current).into_iter().map(ClientRect::of));
                // NB: Reading the rects of an element can lay out again, so the next text node resolves the mapping
                //     against the layout it reads.
                viewport_mapping = None;
            }
        } else if current.class_id().is_a(NodeClassId::Text) {
            // 2. For each Text node selected or partially selected by the range (including when the boundary-points
            //    are identical), include scaled DOMRect object (for the part that is selected, not the whole line box).
            // A text node without a box renders nothing, so it has no rects.
            let Some(host) = host_of(main_thread, current) else {
                continue;
            };
            let Some(slot) = layout_node(main_thread, host, current) else {
                continue;
            };

            if viewport_mapping.is_none() {
                let visual_contexts_need_update =
                    document.cpp_flags().has_layout_box() && host.paint_preparation().visual_contexts_need_update.get();
                let viewport_scroll_offset_is_zero = viewport_scroll_offset(document).is_zero();
                let needs_no_visual_context_update = visual_contexts_need_update
                    && host.read_rows(forced_read(), false, |rows| {
                        client_rects::can_compute_client_rects_without_visual_context_update(
                            rows,
                            slot,
                            viewport_scroll_offset_is_zero,
                        )
                    });
                if !needs_no_visual_context_update {
                    viewport_mapping = Some(viewport_mapping_of(main_thread, host, document));
                }
            }

            let (filter_dom_start, filter_dom_end) = match selection_state {
                SELECTION_STATE_START_AND_END => (start_offset as usize, end_offset as usize),
                SELECTION_STATE_START => (start_offset as usize, usize::MAX),
                SELECTION_STATE_END => (0, end_offset as usize),
                _ => (0, usize::MAX),
            };
            let mapping = viewport_mapping
                .as_ref()
                .map_or_else(ViewportMapping::default, ResolvedViewportMapping::mapping);
            let text_range = TextRange {
                selection_state,
                range_start_offset: start_offset as usize,
                range_end_offset: end_offset as usize,
                filter_dom_start,
                filter_dom_end,
            };
            let selects_text = filter_dom_start < filter_dom_end.min(current.read(main_thread).length());
            host.read_rows(forced_read(), false, |rows| {
                let rect_count = rects.len();
                text_range_rects(rows, slot, text_range, &mapping, |rect| {
                    rects.push(ClientRect::of(rect).rounded_to_float());
                });

                // INTEROP: Selected text that renders nothing, like the space at a soft wrap or a newline, has a rect
                //          with no width beside the rendered text.
                if rects.len() == rect_count
                    && selects_text
                    && selection_state != SELECTION_STATE_FULL
                    && let Some(rect) = unrendered_text_rect(rows, slot, filter_dom_start, &mapping)
                {
                    rects.push(ClientRect::of(rect).rounded_to_float());
                }
            });
        }
    }
    rects
}

/// https://drafts.csswg.org/cssom-view/#dom-range-getboundingclientrect
pub(crate) fn range_bounding_client_rect(main_thread: &mut MayRunScript<'_>, range: &RangeCell) -> ClientRect {
    // 1. Let list be the result of invoking getClientRects() on element.
    let list = range_client_rects(main_thread, range);

    // 2. If the list is empty return a DOMRect object whose x, y, width and height members are zero.
    let Some(&first) = list.first() else {
        return ClientRect::default();
    };

    // 3. If all rectangles in list have zero width or height, return the first rectangle in list.
    // 4. Otherwise, return a DOMRect object describing the smallest rectangle that includes all of the rectangles in
    //    list of which the height or width is not zero.
    list.into_iter()
        .filter(|rect| rect.width != 0.0 && rect.height != 0.0)
        .reduce(ClientRect::united)
        .map_or(first, ClientRect::rounded_to_float)
}

/// The rects that getClientRects() answers for `range`.
/// https://drafts.csswg.org/cssom-view/#dom-range-getclientrects
pub fn range_get_client_rects(cx: impl OnMainThread, range: &RangeCell) -> Vec<ClientRect> {
    let mut main_thread = MayRunScript::of(cx);
    range_client_rects(&mut main_thread, range)
}

/// The rect that getBoundingClientRect() answers for `range`.
/// https://drafts.csswg.org/cssom-view/#dom-range-getboundingclientrect
pub fn range_get_bounding_client_rect(cx: impl OnMainThread, range: &RangeCell) -> ClientRect {
    let mut main_thread = MayRunScript::of(cx);
    range_bounding_client_rect(&mut main_thread, range)
}

/// Whether one of the rects that getClientRects() answers for `range`, a live range or a StaticRange, contains the point
/// (`x`, `y`), in the coordinates of the viewport.
pub fn range_client_rects_contain_point(cx: impl OnMainThread, range: &RangeCell, x: f64, y: f64) -> bool {
    // NB: A rect contains the points of its left and top edges, but not those of its right and bottom edges, so that
    //     the empty rect of a collapsed range contains no point.
    range_get_client_rects(cx, range)
        .iter()
        .any(|rect| x >= rect.x && x < rect.x + rect.width && y >= rect.y && y < rect.y + rect.height)
}

/// What the pointer does over the resizer of a box.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ResizerPointerEvent {
    Down,
    Up,
    Move,
    Cancel,
}

/// A resize of an element by the resizer of its box, which follows the pointer from where it was pressed.
/// https://drafts.csswg.org/css-ui#resize
pub(crate) struct ResizeAction {
    element: crate::dom::weak_node::WeakNode,
    pointer_down_origin: CssPixelPoint,
    last_delta: CssPixelPoint,
    initial_border_box_size: crate::layout::used_values::FfiCssPixelSize,
}

/// Hands a pointer event to the resizer of the box in `slot` of the layout of `document`, or, given the invalid slot, to
/// the resize the document's resizer captured the pointer for. Answers whether the resizer captures the pointer.
/// https://drafts.csswg.org/css-ui#resize
pub fn resizer_pointer_event(
    cx: impl OnMainThread,
    document: &NodeCell,
    slot: NodeSlotId,
    event: ResizerPointerEvent,
    is_primary_button: bool,
    position: CssPixelPoint,
) -> bool {
    let (mut main_thread, document) = crate::dom::bindings::may_run_script_and_node(cx, document);
    let Some(action_slot) = resize_action(&main_thread, document) else {
        return false;
    };
    let action = if slot == NodeSlotId::INVALID {
        action_slot.take()
    } else {
        None
    };
    if event == ResizerPointerEvent::Cancel {
        return false;
    }
    if event == ResizerPointerEvent::Move {
        if action.is_none() {
            return false;
        }
    } else if !is_primary_button {
        // NB: Another button pressed or released during a resize leaves the resize going, until primary is released.
        let captures = action.is_some();
        action_slot.replace(action);
        return captures;
    }

    let element = match &action {
        Some(action) => action.element.get(),
        None => {
            let rows = host_of(&main_thread, document).map(|host| host.fresh_rows(forced_read()));
            rows.and_then(|rows| crate::dom::box_description::dom_node_of_row(&main_thread, document, &rows, slot))
        }
    };
    let Some(element) = element.filter(|element| element.is_connected()) else {
        return false;
    };
    let action = match action {
        None => {
            let initial_border_box_size = host_of(&main_thread, element)
                .and_then(|host| {
                    let box_slot = layout_node(&main_thread, host, element)?;
                    host.read_rows(forced_read(), false, |rows| {
                        rows.paintable_row_is_populated(box_slot)
                            .then(|| paintable_geometry::page_first_fragment_border_box_rect(rows, box_slot).size())
                    })
                })
                .map_or_else(Default::default, Into::into);
            ResizeAction {
                element: crate::dom::weak_node::WeakNode::new(element),
                pointer_down_origin: position,
                last_delta: CssPixelPoint::default(),
                initial_border_box_size,
            }
        }
        Some(mut action) => {
            resize_element(&mut main_thread, element, &mut action, position);
            action
        }
    };
    if event == ResizerPointerEvent::Up {
        return false;
    }
    if let Some(action_slot) = resize_action(&main_thread, document) {
        action_slot.replace(Some(action));
    }
    true
}

fn resize_action<'a>(
    main_thread: &'a MainThread<'_>,
    document: NodeRef,
) -> Option<&'a core::cell::RefCell<Option<ResizeAction>>> {
    host_of(main_thread, document).map(|host| &host.host_tables().resize_action)
}

/// Ends the resize that the resizer of `document` captured the pointer for, where its element was removed, and answers
/// whether it did.
pub fn cancel_resize_if_target_removed(cx: impl OnMainThread, document: &NodeCell) -> bool {
    let (main_thread, document) = crate::dom::bindings::main_thread_and_node(cx, document);
    let Some(action_slot) = resize_action(&main_thread, document) else {
        return false;
    };
    action_slot
        .borrow_mut()
        .take_if(|action| action.element.get().is_none_or(|element| !element.is_connected()))
        .is_some()
}

/// https://drafts.csswg.org/css-ui#resize
fn resize_element(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    action: &mut ResizeAction,
    pointer_position: CssPixelPoint,
) {
    use crate::css::property_metadata::property_id;
    let Some((size, axes, delta)) = host_of(main_thread, element).and_then(|host| {
        let slot = layout_node(main_thread, host, element)?;
        let mapping = viewport_mapping_of(main_thread, host, element.document());
        crate::layout::script_entries::resized_size(
            host,
            slot,
            action.initial_border_box_size,
            &mapping.mapping(),
            action.pointer_down_origin,
            pointer_position,
        )
    }) else {
        return;
    };
    let previous = core::mem::replace(&mut action.last_delta, delta);
    // https://drafts.csswg.org/css-ui/#resize
    // If an element is resized in only one dimension, only the corresponding property is set, not both.
    for (property, length, changed) in [
        (property_id::WIDTH, size.width, axes.horizontal && delta.x != previous.x),
        (property_id::HEIGHT, size.height, axes.vertical && delta.y != previous.y),
    ] {
        if !changed {
            continue;
        }
        let value = format!("{}px", length.round().to_int().max(0));
        set_inline_style_property(
            main_thread,
            element,
            property,
            Some(&ak::Utf16String::from_ascii(value.as_bytes())),
        );
    }
}

/// What an element has scrolled to, and the edges the most recent relative scroll of its scrolling box went toward, as
/// scroll-state(scrolled) reads them.
/// https://drafts.csswg.org/css-conditional-5/#scrolled
#[derive(Default)]
pub(crate) struct ElementScrollState {
    offset: Cell<CssPixelPoint>,
    last_relative_scroll_direction: Cell<u8>,
}

fn element_scroll_state<'a>(element: NodeRef) -> Option<&'a ElementScrollState> {
    rare_extras(element)?
        .rarer()?
        .element_scroll
        .get()
        .map(|state| &**state)
}

/// What `element` itself has scrolled to.
pub(crate) fn element_scroll_offset(element: NodeRef) -> CssPixelPoint {
    element_scroll_state(element).map_or_else(CssPixelPoint::default, |state| state.offset.get())
}

pub(crate) fn last_relative_scroll_direction(element: NodeRef) -> u8 {
    element_scroll_state(element).map_or(0, |state| state.last_relative_scroll_direction.get())
}

pub(crate) fn set_last_relative_scroll_direction(main_thread: &mut MainThread<'_>, element: NodeRef, direction: u8) {
    if direction == last_relative_scroll_direction(element) {
        return;
    }
    let rarer = ensure_rare_extras(main_thread, element).ensure_rarer();
    rarer
        .element_scroll
        .get_or_init(Box::default)
        .last_relative_scroll_direction
        .set(direction);
}

/// Whether `element`, which is not scrolled, stays so without being scrolled to its origin: once style is up to date, its
/// computed scroll snap strictness is none, and neither a smooth scroll nor the compositor is about to move it.
fn stays_at_scroll_origin(main_thread: &mut MayRunScript<'_>, element: NodeRef) -> bool {
    let document = element.document();
    let node_id = crate::dom::node_directory::unique_id(main_thread, element);
    let id = FfiAsyncScrollNodeStableId::of(node_id, AsyncScrollNodeKind::Element);
    if (super::scroll_hooks::hooks().box_may_leave_its_offset)(document.cell(), id) {
        return false;
    }
    update_style(main_thread, document);
    as_element(main_thread, element).installed_style().is_none_or(|style| {
        style.computed_values().misc_interaction().scroll_snap_strictness == scroll_snap_strictness::NONE
    })
}

/// Stores what `element` has scrolled to and publishes it to its document's layout, unless it is there already.
fn store_element_scroll_offset(main_thread: &mut MayRunScript<'_>, element: NodeRef, offset: CssPixelPoint) -> bool {
    let old_offset = element_scroll_offset(element);
    if old_offset == offset {
        return false;
    }
    if !offset.is_zero() {
        let rarer = ensure_rare_extras(main_thread, element).ensure_rarer();
        rarer.element_scroll.get_or_init(Box::default).offset.set(offset);
    } else if let Some(state) = element_scroll_state(element) {
        state.offset.set(CssPixelPoint::default());
    }
    publish_element_scroll_offset(main_thread, element);
    if old_offset.is_zero() != offset.is_zero() {
        input_shadow_tree::element_started_or_stopped_being_scrolled(main_thread, element);
    }
    true
}

/// Publishes what `element` has scrolled to to the layout of its document, which holds it against the element's
/// identity for the rows a build stamps for it.
pub(super) fn publish_element_scroll_offset(main_thread: &MainThread<'_>, element: NodeRef) {
    let Some(style_node_id) = element.read(main_thread).core().style_node_id() else {
        return;
    };
    let offset = element_scroll_offset(element);
    set_element_scroll_offset(sheet_input::host_of(element.document()), style_node_id, offset);
}

/// Has the navigable of `document` store the scroll offset that layout settled on for the box in `slot`.
// NB: The compositor keeps the box in the same scroll range as it takes in the frame of this layout, from wherever the
//     user has scrolled it since. A jump to the offset this thread knows would take that scroll back. But a later
//     layout can widen the range again before any frame has this one's in it, and the compositor then never clamps the
//     box, so it reports where it keeps the box instead.
pub(crate) fn report_clamped_scroll_offset(
    main_thread: &MainThread<'_>,
    host: &DocumentHost,
    slot: NodeSlotId,
    offset: CssPixelPoint,
) {
    let document = crate::layout::document_of(host);
    let scroll_box = ScrollBox {
        cx: OnMainThreadByContract::of(main_thread),
        document: document.cell(),
        slot,
    };
    if let Some((id, offset)) = scroll_box.move_to(offset) {
        (scroll_hooks::hooks().report_clamped_scroll_offset)(document.cell(), id, offset);
    }
}

/// `offset` clamped to the scroll range of the viewport of `document`, where its layout is up to date.
pub fn clamp_to_viewport_scroll_range(
    cx: OnMainThreadByContract,
    document: &NodeCell,
    offset: CssPixelPoint,
) -> CssPixelPoint {
    let document = crate::dom::bindings::node(cx, document);
    if !layout_is_up_to_date(document) {
        return offset;
    }
    ScrollBox::of_node(cx, document.cell(), document.cell())
        .map_or(offset, |viewport| viewport.clamp_scroll_offset(offset))
}

/// Scrolls the viewport of `document`, the active one of its navigable, to `offset`, unless it is there.
fn move_viewport(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    offset: CssPixelPoint,
    request: CompositorScrollRequest,
) {
    // OPTIMIZATION: This makes no cell for the scrolls of a navigable that nothing scrolls.
    if node_navigable(document).is_none_or(|navigable| navigable.viewport_scroll_offset() == offset) {
        return;
    }
    let viewport = FfiAsyncScrollNodeStableId::of(unique_id(main_thread, document), AsyncScrollNodeKind::Viewport);
    (scroll_hooks::hooks().store_viewport_scroll_offset.get(main_thread))(document.cell(), viewport, offset, request);
}

/// Clamps the scroll offset of the viewport of `document`, the active one of its navigable, to its layout.
pub(crate) fn clamp_viewport_scroll_offset(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    let cx = OnMainThreadByContract::of(main_thread);
    let offset = clamp_to_viewport_scroll_range(cx, document.cell(), viewport_scroll_offset(document));
    move_viewport(main_thread, document, offset, CompositorScrollRequest::None);
}

/// https://drafts.csswg.org/cssom-view-1/#scroll-to-the-beginning-of-the-document
pub(crate) fn scroll_to_the_beginning_of_the_document(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    // FIXME: Actually implement this algorithm
    move_viewport(
        main_thread,
        document,
        CssPixelPoint::default(),
        CompositorScrollRequest::ProgrammaticJump,
    );
}

/// The viewport's part of storing a scroll offset of it, where `document` is the active document of `navigable`.
/// Answers whether the offset moved the viewport.
pub fn store_viewport_scroll_offset(
    cx: impl OnMainThread,
    navigable: LocalNavigableRef,
    document: &NodeCell,
    offset: CssPixelPoint,
) -> bool {
    let (mut main_thread, document) = crate::dom::bindings::may_run_script_and_node(cx, document);
    if navigable.viewport_scroll_offset() == offset {
        return false;
    }
    navigable.set_viewport_scroll_offset(offset);
    // The viewport's row holds the offset, which is published next to the store it mirrors rather than by each
    // caller. A document without a layout tree is handed it when it builds one.
    if let Some(host) = host_if_made(document) {
        set_viewport_scroll_offset(host, offset);
    }

    // https://w3c.github.io/csswg-drafts/cssom-view-1/#scrolling-events
    // Whenever a viewport gets scrolled (whether in response to user interaction or by an API), the user agent must
    // run these steps:

    // 1. Let doc be the viewport’s associated Document.

    // FIXME: 2. If doc is a snap container, run the steps to update scrollsnapchanging targets for doc with doc’s
    //    eventual snap target in the block axis as newBlockTarget and doc’s eventual snap target in the inline axis
    //    as newInlineTarget.

    // 3. If (doc, "scroll") is already in doc’s pending scroll events, abort these steps.
    // 4. Append (doc, "scroll") to doc’s pending scroll events.
    append_pending_scroll_event_at(
        &mut main_thread,
        document,
        EventTargetRef::from(document),
        PendingScrollEventType::Scroll,
    );

    request_frame_for_pending_repaint(document);
    images_did_set_viewport_rect(&mut main_thread, document);
    // Schedule the HTML event loop to ensure that a `resize` event gets fired.
    // SAFETY: The call is made on the main thread.
    unsafe { web_html_schedule_event_loop() };
    true
}

/// Writes what names the scroll node of the box of `element` to `out`. Answers whether it has one.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_element_async_scroll_node_stable_id(
    element: EntryNode<'_>,
    out: &mut FfiAsyncScrollNodeStableId,
) -> bool {
    let (main_thread, element) = element.enter();
    let document = element.document();
    let scroll_box = ScrollBox::of_node(
        OnMainThreadByContract::of(&main_thread),
        document.cell(),
        element.cell(),
    );
    write_scroll_node_of(scroll_box, out)
}

/// What names the scroll node that the compositor scrolls for a key pressed in `document`, where such a key scrolls from
/// the box of `scroll_target`, or from the viewport where that is none.
pub(crate) fn scroll_node_of_keys(
    main_thread: &MainThread<'_>,
    document: NodeRef,
    scroll_target: Option<NodeRef>,
) -> Option<FfiAsyncScrollNodeStableId> {
    let cx = OnMainThreadByContract::of(main_thread);
    let viewport = ScrollBox::of_node(cx, document.cell(), document.cell())?;
    let target = scroll_target
        .and_then(|scroll_target| ScrollBox::of_node(cx, document.cell(), scroll_target.cell()))
        .unwrap_or(viewport);
    if target.is_viewport() {
        return target.facts().stable_id;
    }
    // The compositor starts a key scroll at the first box a wheel can scroll. If a box around the target keeps the
    // scrolls of keys to itself, the keys are scrolled by here, where every box in the chain is seen.
    let a_box_keeps_scrolls_to_itself = [(1.0, 0.0), (0.0, 1.0)].into_iter().any(|(delta_x, delta_y)| {
        target
            .box_ending_scroll_chain(delta_x, delta_y)
            .is_some_and(|scroll_box| {
                let facts = scroll_box.facts();
                !facts.is_viewport && !facts.scrolls_horizontally_by_wheel && !facts.scrolls_vertically_by_wheel
            })
    });
    if a_box_keeps_scrolls_to_itself {
        return None;
    }
    let scroll_box = target.first_wheel_scrollable_box_in_containing_block_chain();
    scroll_box.unwrap_or(viewport).facts().stable_id
}

/// How far a key scrolls the viewport of `document` by a page, in CSS pixels.
pub(crate) fn viewport_page_scroll_distance(main_thread: &MainThread<'_>, document: NodeRef) -> f64 {
    ScrollBox::of_node(
        OnMainThreadByContract::of(main_thread),
        document.cell(),
        document.cell(),
    )
    .map_or(0.0, |viewport| viewport.page_scroll_distance().to_double())
}

fn write_scroll_node_of(scroll_box: Option<ScrollBox<'_>>, out: &mut FfiAsyncScrollNodeStableId) -> bool {
    let id = scroll_box.and_then(|scroll_box| scroll_box.facts().stable_id);
    id.inspect(|&id| *out = id).is_some()
}

/// Shows or hides the overlay scrollbar of the scroll node `id` along an axis, which the compositor fades, so that hit
/// testing passes a hidden one by. Answers whether the node has a box in the committed layout of `document`.
// NB: The compositor can report this while layout is out of date.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_set_overlay_scrollbar_hidden(
    document: EntryNode<'_>,
    id: &FfiAsyncScrollNodeStableId,
    vertical: bool,
    hidden: bool,
) -> bool {
    let (main_thread, document) = document.enter();
    let cx = OnMainThreadByContract::of(&main_thread);
    let Some(scroll_box) = ScrollBox::of(cx, document.cell(), *id, ScrollBoxLookup::LayoutWithCommittedBox) else {
        return false;
    };
    let direction = if vertical {
        ScrollDirection::Vertical
    } else {
        ScrollDirection::Horizontal
    };
    crate::painting::paint_changes::set_scrollbar_hidden(scroll_box.host(), scroll_box.slot, direction, hidden);
    true
}

/// The element that the scroll node `id` of `document` stands for, or generates its pseudo-element, if the node has a
/// box in the committed layout.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_element_of_scroll_node_with_box(
    document: EntryNode<'_>,
    id: &FfiAsyncScrollNodeStableId,
) -> RawNullableNodeRef {
    let (mut main_thread, document) = document.enter();
    let cx = OnMainThreadByContract::of(&main_thread);
    ScrollBox::of(cx, document.cell(), *id, ScrollBoxLookup::LayoutWithCommittedBox)
        .and_then(|_| element_of_scroll_node(&mut main_thread, document, id.node_id))
        .into()
}

/// The type of a pending scroll event.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PendingScrollEventType {
    Scroll,
    ScrollEnd,
}

struct PendingScrollEvent {
    target: EventTargetMember,
    event_type: PendingScrollEventType,
}

// https://drafts.csswg.org/cssom-view-1/#document-pending-scroll-events
// Each Document has an associated list of pending scroll events, which stores pairs of (EventTarget, DOMString),
// initially empty.
#[derive(Default)]
pub(crate) struct PendingScrollEvents {
    events: UnsafeCell<Vec<PendingScrollEvent>>,
    /// NB: The events the scroll steps took out of the list stay here while they fire, as a target removed from its
    ///     document may be referenced only by them.
    firing: UnsafeCell<Vec<PendingScrollEvent>>,
}

impl libsnapshot_rust::field::AtRest for PendingScrollEvents {
    fn is_at_rest(&self) -> bool {
        // SAFETY: Nothing changes the lists meanwhile.
        unsafe { (*self.events.get()).is_empty() && (*self.firing.get()).is_empty() }
    }
}

// SAFETY: Visits the targets in place, in memory that the document owns, which only the algorithms here grow, write
//         and free while it lives, never a finalizer or sweep callback.
unsafe impl Trace for PendingScrollEvents {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        // SAFETY: Nothing writes the lists while the collector runs.
        let (pending, firing) = unsafe { (&*self.events.get(), &*self.firing.get()) };
        for event in pending.iter().chain(firing) {
            event.target.trace(visitor);
        }
    }
}

/// Appends (`target`, `event_type`) to the pending scroll events of `document`, unless it is already in them. Returns
/// whether it was appended.
pub fn append_pending_scroll_event(
    cx: impl OnMainThread,
    document: &NodeCell,
    target: &EventTargetCell,
    event_type: PendingScrollEventType,
) -> bool {
    let (mut main_thread, document) = crate::dom::bindings::main_thread_and_node(cx, document);
    let target = EventTargetRef::from_cell(target, &main_thread);
    append_pending_scroll_event_at(&mut main_thread, document, target, event_type)
}

/// See [`append_pending_scroll_event`].
pub(super) fn append_pending_scroll_event_at(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    target: EventTargetRef,
    event_type: PendingScrollEventType,
) -> bool {
    let events = &crate::css::scroll_state::ensure_scroll_state(main_thread, document).pending_scroll_events;
    // SAFETY: Nothing borrows the list across a call out of this module.
    let pending = unsafe { &mut *events.events.get() };
    if pending
        .iter()
        .any(|event| event.event_type == event_type && event.target.holds(target))
    {
        return false;
    }
    pending.push(PendingScrollEvent {
        target: EventTargetMember::null(),
        event_type,
    });
    pending.last().expect("the event was pushed").target.set(Some(target));
    true
}

/// https://drafts.csswg.org/cssom-view-1/#document-run-the-scroll-steps
pub(crate) fn run_the_scroll_steps(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    let Some(events) = crate::css::scroll_state::scroll_state(document).map(|state| &state.pending_scroll_events)
    else {
        return;
    };

    // FIXME: 1. For each scrolling box box that was scrolled:
    //        ...

    // 2. For each item (target, type) in doc’s pending scroll events, in the order they were added to the list, run
    //    these substeps:
    // SAFETY: Nothing borrows the lists across a call out of this module.
    let (start, end) = unsafe {
        let firing = &mut *events.firing.get();
        let start = firing.len();
        firing.append(&mut *events.events.get());
        (start, firing.len())
    };
    for index in start..end {
        // SAFETY: Firing only appends to the list past `end`, and takes those events out again before it returns.
        let (target, event_type) = unsafe {
            let event = &(&*events.firing.get())[index];
            (
                EventTargetRef::from_member(&event.target).expect("a pending scroll event has a target"),
                event.event_type,
            )
        };
        let scrollend;
        let event_type = match event_type {
            PendingScrollEventType::Scroll => dispatch::SCROLL,
            PendingScrollEventType::ScrollEnd => {
                scrollend = ak::fly_string!("scrollend");
                scrollend.raw_identity()
            }
        };
        // 1. If target is a Document, and type is "scroll" or "scrollend", fire an event named type that bubbles at target.
        if target.as_node().is_some_and(NodeRef::is_document) {
            dispatch::fire_an_event_at(main_thread, target, event_type, EVENT_INIT_BUBBLES);
        }
        // FIXME: 2. Otherwise, if type is "scrollsnapchange", then:
        // FIXME: 3. Otherwise, if type is "scrollsnapchanging", then:
        // 4. Otherwise, fire an event named type at target.
        else {
            dispatch::fire_an_event_at(main_thread, target, event_type, 0);
        }
    }

    // 3. Empty doc’s pending scroll events.
    // AD-HOC: The list was emptied as its events were taken out in step 2, so that the events added while those fire
    //         are kept for the next time.
    // SAFETY: Nothing borrows the list across a call out of this module.
    unsafe { (&mut *events.firing.get()).truncate(start) };
}

/// How the scrolls of a navigable find the box of a scroll node.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ScrollBoxLookup {
    /// The box of the layout tree.
    Layout,
    /// The committed box, of a viewport or an element only, which a scroll the compositor reports reads, as layout can
    /// be out of date then.
    Committed,
    /// The box of the layout tree, if it has a committed box.
    LayoutWithCommittedBox,
}

/// What a scroll reads of a box of the layout of a document.
pub struct ScrollBoxFacts {
    pub has_committed_box: bool,
    pub stable_id: Option<FfiAsyncScrollNodeStableId>,
    pub scroll_offset: CssPixelPoint,
    pub scrolls_horizontally_by_wheel: bool,
    pub scrolls_vertically_by_wheel: bool,
    pub is_viewport: bool,
}

/// The element a scroll node of `document` stands for, or generates its pseudo-element, if it is in the document.
fn element_of_scroll_node(main_thread: &mut MainThread<'_>, document: NodeRef, node_id: i64) -> Option<NodeRef> {
    crate::dom::node_directory::node_from_unique_id(main_thread, node_id)
        .filter(|node| node.is_element() && node.document() == document)
}

// INTEROP: The text of a text field scrolls in a box inside the field's shadow tree, which authors cannot listen on and
//          whose scroll events do not leave it. Other engines fire those events at the field instead.
fn scroll_event_target_for_element(element: NodeRef) -> NodeRef {
    let root = element.root();
    match root
        .host()
        .filter(|host| root.is_shadow_root() && host.class_id() == NodeClassId::HTMLInputElement)
    {
        Some(input) if input_shadow_tree::inner_text_element(input) == Some(element) => input,
        _ => element,
    }
}

/// The unique ID of `node`.
pub fn unique_id_of(cx: impl OnMainThread, node: &NodeCell) -> i64 {
    let (mut main_thread, node) = crate::dom::bindings::main_thread_and_node(cx, node);
    crate::dom::node_directory::unique_id(&mut main_thread, node)
}

/// The element of the element scroll node `node_id` of `document`.
pub fn element_of(cx: impl OnMainThread, document: &NodeCell, node_id: i64) -> Option<NonNull<c_void>> {
    let (mut main_thread, document) = crate::dom::bindings::main_thread_and_node(cx, document);
    Some(NonNull::from(element_of_scroll_node(&mut main_thread, document, node_id)?.cell()).cast())
}

/// The target of the scroll events of the element scroll node `node_id` of `document`, or none if the element is not in
/// the document.
pub fn scroll_event_target_of_element(
    cx: impl OnMainThread,
    document: &NodeCell,
    node_id: i64,
) -> Option<NonNull<c_void>> {
    let (mut main_thread, document) = crate::dom::bindings::main_thread_and_node(cx, document);
    let element = element_of_scroll_node(&mut main_thread, document, node_id)?;
    NonNull::new(
        EventTargetRef::from(scroll_event_target_for_element(element))
            .as_ptr()
            .cast_mut()
            .cast(),
    )
}

/// Whether `target`, the target of the scroll events of a box, is an element in `document`.
///
/// # Safety
///
/// `target` must be a live event target.
pub unsafe fn is_element_in_document(cx: impl OnMainThread, document: &NodeCell, target: NonNull<c_void>) -> bool {
    let (main_thread, document) = crate::dom::bindings::main_thread_and_node(cx, document);
    // SAFETY: Guaranteed by the caller.
    let target = unsafe { EventTargetRef::from_cell(target.cast().as_ref(), &main_thread) };
    target
        .as_node()
        .is_some_and(|node| node.is_element() && node.document() == document && node.is_connected())
}

/// What the element scroll node `node_id` of `document` has scrolled to, if the element is in the document.
pub fn element_scroll_offset_of(cx: impl OnMainThread, document: &NodeCell, node_id: i64) -> Option<CssPixelPoint> {
    let (mut main_thread, document) = crate::dom::bindings::main_thread_and_node(cx, document);
    element_of_scroll_node(&mut main_thread, document, node_id).map(element_scroll_offset)
}

/// Stores what the element scroll node `node_id` of `document` has scrolled to, and answers whether that moved it.
pub fn store_element_scroll_offset_of(
    cx: impl OnMainThread,
    document: &NodeCell,
    node_id: i64,
    offset: CssPixelPoint,
) -> bool {
    let (mut main_thread, document) = crate::dom::bindings::may_run_script_and_node(cx, document);
    let Some(element) = element_of_scroll_node(&mut main_thread, document, node_id) else {
        return false;
    };
    if !store_element_scroll_offset(&mut main_thread, element, offset) {
        return false;
    }
    note_element_scrolled(cx, document.cell(), element);
    true
}

/// https://drafts.csswg.org/cssom-view-1/#scrolling-events
fn note_element_scrolled(cx: impl OnMainThread, document: &NodeCell, element: NodeRef) {
    // Whenever an element gets scrolled (whether in response to user interaction or by an API), the user agent must
    // run these steps:

    // 1. Let doc be the element’s node document.

    // FIXME: 2. If the element is a snap container, run the steps to update snapchanging targets for the element
    //           with the element’s eventual snap target in the block axis as newBlockTarget and the element’s
    //           eventual snap target in the inline axis as newInlineTarget.

    // 3. If (element, "scroll") is already in doc’s pending scroll events, abort these steps.
    // 4. Append (element, "scroll") to doc’s pending scroll events.
    let target = EventTargetRef::from(scroll_event_target_for_element(element));
    // SAFETY: The target is live.
    let target = unsafe { &*target.as_ptr() };
    append_pending_scroll_event(cx, document, target, PendingScrollEventType::Scroll);
}

/// What the pseudo-element scroll node `id` of `document` has scrolled to, if its element is in the document.
pub fn pseudo_element_scroll_offset_of(
    cx: impl OnMainThread,
    document: &NodeCell,
    id: FfiAsyncScrollNodeStableId,
) -> Option<CssPixelPoint> {
    let (mut main_thread, document) = crate::dom::bindings::main_thread_and_node(cx, document);
    let element = element_of_scroll_node(&mut main_thread, document, id.node_id)?;
    Some(super::pseudo_element::scroll_offset(element, id.pseudo_element_type))
}

/// Stores what the pseudo-element scroll node `id` of `document` has scrolled to, and answers whether that moved it.
pub fn store_pseudo_element_scroll_offset_of(
    cx: impl OnMainThread,
    document: &NodeCell,
    id: FfiAsyncScrollNodeStableId,
    offset: CssPixelPoint,
) -> bool {
    let (mut main_thread, document) = crate::dom::bindings::main_thread_and_node(cx, document);
    let Some(element) = element_of_scroll_node(&mut main_thread, document, id.node_id) else {
        return false;
    };
    if !super::pseudo_element::store_scroll_offset(element, id.pseudo_element_type, offset) {
        return false;
    }
    note_element_scrolled(cx, document.cell(), element);
    true
}

/// The snap containers of `document` to re-snap now, if a re-snap is scheduled and the document has laid out for it,
/// which cancels what was scheduled.
pub fn take_scroll_containers_to_re_snap(cx: impl OnMainThread, document: &NodeCell) -> Vec<NodeSlotId> {
    let (main_thread, document) = crate::dom::bindings::main_thread_and_node(cx, document);
    let core = document.document_core();
    if !core.needs_scroll_container_resnap.get() {
        return Vec::new();
    }
    if !core.may_have_scroll_snap_areas.get() {
        core.needs_scroll_container_resnap.set(false);
        return Vec::new();
    }
    // NB: Not every completed layout update leaves usable layout behind, such as one for a document created for
    //     template contents; re-snapping then waits for an update that does.
    if !layout_is_up_to_date(document) || is_running_update_layout(document) {
        return Vec::new();
    }
    let cx = OnMainThreadByContract::of(&main_thread);
    let viewport = ScrollBox::of_node(cx, document.cell(), document.cell());
    let Some(viewport) = viewport.filter(|viewport| viewport.has_committed_box()) else {
        return Vec::new();
    };
    core.needs_scroll_container_resnap.set(false);
    crate::painting::ffi::scroll_snap_containers(&main_thread, document, viewport.host())
}

/// Schedules a re-snap of the scroll containers of `document` after its next layout update.
pub fn schedule_scroll_container_resnap(cx: impl OnMainThread, document: &NodeCell) {
    let (_, document) = crate::dom::bindings::main_thread_and_node(cx, document);
    document.document_core().needs_scroll_container_resnap.set(true);
}

/// A box of the layout of `document`, in the row `slot`, as the scrolls of its navigable read it.
#[derive(Clone, Copy)]
pub struct ScrollBox<'a> {
    pub cx: OnMainThreadByContract,
    pub document: &'a NodeCell,
    pub slot: NodeSlotId,
}

// NB: The methods are not generic, so that the exports of this crate they call are called from this crate.
impl<'a> ScrollBox<'a> {
    /// The box of the scroll node `id` of `document` that `lookup` finds, if any.
    pub fn of(
        cx: OnMainThreadByContract,
        document: &'a NodeCell,
        id: FfiAsyncScrollNodeStableId,
        lookup: ScrollBoxLookup,
    ) -> Option<Self> {
        use crate::layout::node_data::GENERATED_FOR_LAST_SYNTHETIC;
        let (mut main_thread, document_ref) = crate::dom::bindings::main_thread_and_node(cx, document);
        let host = host_if_made(document_ref)?;
        let slot = if id.kind == AsyncScrollNodeKind::Viewport {
            if id.node_id != crate::dom::node_directory::unique_id(&mut main_thread, document_ref) {
                return None;
            }
            host.row_identities(forced_read()).bound_viewport_row()?
        } else {
            let element = element_of_scroll_node(&mut main_thread, document_ref, id.node_id)?;
            let style_node = element.read(&main_thread).core().style_node_id()?;
            let identities = host.row_identities(forced_read());
            match id.kind {
                AsyncScrollNodeKind::Element => {
                    let slot = identities.bound_row(style_node)?;
                    if element.class_id() == NodeClassId::HTMLFieldSetElement {
                        host.read_rows(forced_read(), false, |rows| {
                            rows.fieldset_scroll_box(slot).unwrap_or(slot)
                        })
                    } else {
                        slot
                    }
                }
                // NB: Only a synthetic pseudo-element has a box of its own, which its generating element names.
                AsyncScrollNodeKind::PseudoElement
                    if lookup != ScrollBoxLookup::Committed
                        && id.pseudo_element_type < GENERATED_FOR_LAST_SYNTHETIC =>
                {
                    identities.bound_pseudo_element_row(style_node, id.pseudo_element_type + 1)?
                }
                _ => return None,
            }
        };
        (render_state_has_paintable_row(host, slot) || lookup == ScrollBoxLookup::Layout).then_some(Self {
            cx,
            document,
            slot,
        })
    }

    fn main_thread_document_and_host(
        self,
        cx: impl OnMainThread,
    ) -> (MayRunScript<'static>, NodeRef, &'static DocumentHost) {
        let (main_thread, document) = crate::dom::bindings::may_run_script_and_node(cx, self.document);
        let host = host_if_made(document).expect("a document with a box has a layout");
        (main_thread, document, host)
    }

    pub(crate) fn host(self) -> &'static DocumentHost {
        self.main_thread_document_and_host(self.cx).2
    }

    pub(crate) fn slot(self) -> NodeSlotId {
        self.slot
    }

    pub fn facts(self) -> ScrollBoxFacts {
        let (mut main_thread, document, host) = self.main_thread_document_and_host(self.cx);
        let slot = self.slot;
        let stable_id = crate::dom::box_description::async_scroll_node_stable_id(
            &mut main_thread,
            document,
            host,
            forced_read(),
            slot,
        );
        let has_committed_box = render_state_has_paintable_row(host, slot);
        let axes = crate::painting::ffi::layout_row_paintable_wheel_scrollable_axes(host, slot);
        let is_viewport =
            host.read_rows(forced_read(), false, |rows| rows.node_kind_if_live(slot)) == Some(NodeKind::Viewport);
        ScrollBoxFacts {
            has_committed_box,
            stable_id,
            scroll_offset: self.scroll_offset(),
            scrolls_horizontally_by_wheel: axes.horizontal,
            scrolls_vertically_by_wheel: axes.vertical,
            is_viewport,
        }
    }

    /// What the box has scrolled to, or zero without a committed box.
    pub(crate) fn scroll_offset(self) -> CssPixelPoint {
        if !self.has_committed_box() {
            return CssPixelPoint::default();
        }
        row_scroll_offset(self.host(), self.slot)
    }

    /// The minimum and maximum scroll offsets of the box.
    pub fn scroll_range(self) -> (CssPixelPoint, CssPixelPoint) {
        crate::painting::ffi::scroll_range(self.host(), self.slot)
    }

    fn has_scrollable_overflow_ignoring_committed_box(self) -> bool {
        crate::painting::ffi::scrollable_overflow(self.host(), self.slot).is_some()
    }

    /// Whether the box has a committed box with scrollable overflow.
    pub fn has_scrollable_overflow(self) -> bool {
        render_state_has_paintable_row(self.host(), self.slot) && self.has_scrollable_overflow_ignoring_committed_box()
    }

    /// The scrolling area of the box, which has scrollable overflow, and whether it overflows rightward and downward.
    pub fn scrolling_area(self) -> (CssPixelRect, bool, bool) {
        let overflow = crate::painting::ffi::scrollable_overflow(self.host(), self.slot)
            .expect("a box with a scrolling area has scrollable overflow");
        let directions = crate::painting::ffi::physical_overflow_directions(self.host(), self.slot);
        (
            overflow.rect.on_page(),
            directions.horizontal_axis_is_positive,
            directions.vertical_axis_is_positive,
        )
    }

    /// `offset` clamped to the scroll range of the box, if it has scrollable overflow.
    pub fn clamp_scroll_offset(self, offset: CssPixelPoint) -> CssPixelPoint {
        if !self.has_scrollable_overflow_ignoring_committed_box() {
            return offset;
        }
        let (minimum, maximum) = self.scroll_range();
        CssPixelPoint::new(
            offset.x.clamp(minimum.x, maximum.x),
            offset.y.clamp(minimum.y, maximum.y),
        )
    }

    /// The scroll node that scrolling the box to `offset`, clamped to its scroll range, moves, and where to, if it
    /// moves one.
    pub fn move_to(self, offset: CssPixelPoint) -> Option<(FfiAsyncScrollNodeStableId, CssPixelPoint)> {
        if !self.has_scrollable_overflow() {
            return None;
        }
        let facts = self.facts();
        let offset = self.clamp_scroll_offset(offset);
        facts
            .stable_id
            .filter(|_| offset != facts.scroll_offset)
            .zip(Some(offset))
    }

    /// https://drafts.csswg.org/css-scroll-snap-1/#choosing
    /// The snap position of the box for a scroll to `destination`.
    pub fn select_snap_destination(
        self,
        destination: CssPixelPoint,
        strategy: &SnapSelectionStrategy,
    ) -> SnapDestination {
        let host = self.host();
        render_state_has_paintable_row(host, self.slot)
            .then(|| crate::painting::ffi::select_snap_destination(host, self.slot, destination, strategy))
            .flatten()
            .unwrap_or(SnapDestination {
                position: destination,
                snapped_x: false,
                snapped_y: false,
                evaluated_x: false,
                evaluated_y: false,
                snapped_areas: SnappedAreas::default(),
            })
    }

    /// Selects the snap position the box, the box of the scroll node `id`, re-snaps to from `current_offset`, and
    /// records the snap areas it is snapped to then. Answers the position, and whether those are the areas it was
    /// snapped to before.
    pub fn select_resnap_destination(
        self,
        id: &FfiAsyncScrollNodeStableId,
        current_offset: CssPixelPoint,
    ) -> (CssPixelPoint, bool) {
        let (mut main_thread, document, host) = self.main_thread_document_and_host(self.cx);
        let selection = crate::css::scroll_state::snapped_areas_of_scroll_container(document, id);
        let destination = render_state_has_paintable_row(host, self.slot)
            .then(|| {
                crate::painting::ffi::select_resnap_destination(
                    &mut main_thread,
                    host,
                    self.slot,
                    current_offset,
                    &selection,
                    document.document_core().focused_area(),
                    document.document_core().target_element(),
                )
            })
            .flatten();
        let (position, areas) = destination.map_or((current_offset, SnappedAreas::default()), |destination| {
            (destination.position, destination.snapped_areas)
        });
        let re_snapped_to_same_areas = crate::css::scroll_state::record_snapped_areas(
            &mut main_thread,
            document,
            id,
            &areas.x,
            &areas.y,
            true,
            true,
        );
        (position, re_snapped_to_same_areas)
    }

    /// The box of the layout node of `node`, a node of `document` or `document` itself, whose box is the viewport.
    pub fn of_node(cx: OnMainThreadByContract, document: &'a NodeCell, node: &NodeCell) -> Option<Self> {
        let (main_thread, document_ref) = crate::dom::bindings::main_thread_and_node(cx, document);
        let host = host_if_made(document_ref)?;
        let node = NodeRef::from_cell(node, &main_thread);
        let slot = if node == document_ref {
            host.row_identities(forced_read()).bound_viewport_row()?
        } else {
            layout_node(&main_thread, host, node)?
        };
        Some(Self { cx, document, slot })
    }

    fn with_slot(self, slot: NodeSlotId) -> Option<Self> {
        (slot != NodeSlotId::INVALID).then_some(Self { slot, ..self })
    }

    pub fn containing_block(self) -> Option<Self> {
        self.with_slot(crate::layout::host_reads::layout_row_containing_block_if_live(
            self.host(),
            self.slot,
        ))
    }

    /// The nearest box in the containing block chain, this one included, that keeps a scroll step by the delta to
    /// itself instead of passing it on to a scroller around it.
    pub fn box_ending_scroll_chain(self, delta_x: f64, delta_y: f64) -> Option<Self> {
        let host = self.host();
        self.with_slot(crate::painting::ffi::render_state_box_ending_scroll_chain(
            host, self.slot, delta_x, delta_y,
        ))
    }

    /// What names the scroll containers around the box, this one included, innermost first.
    pub fn scroll_chain(self) -> Vec<libcompositing_rust::scrolling::AsyncScrollNodeStableID> {
        let (mut main_thread, document, host) = self.main_thread_document_and_host(self.cx);
        let boxes = core::iter::successors(Some(self), |scroll_box| scroll_box.containing_block());
        boxes
            .filter(|scroll_box| {
                host.read_rows(forced_read(), false, |rows| {
                    crate::painting::style_queries::is_scroll_container(rows, scroll_box.slot)
                })
            })
            .filter_map(|scroll_box| {
                crate::dom::box_description::async_scroll_node_stable_id(
                    &mut main_thread,
                    document,
                    host,
                    forced_read(),
                    scroll_box.slot,
                )
            })
            .map(Into::into)
            .collect()
    }

    pub fn is_viewport(self) -> bool {
        self.host()
            .read_rows(forced_read(), false, |rows| rows.node_kind_if_live(self.slot))
            == Some(NodeKind::Viewport)
    }

    pub fn has_committed_box(self) -> bool {
        render_state_has_paintable_row(self.host(), self.slot)
    }

    pub fn first_wheel_scrollable_box_in_containing_block_chain(self) -> Option<Self> {
        let host = self.host();
        self.with_slot(
            crate::painting::ffi::render_state_first_wheel_scrollable_box_in_containing_block_chain(host, self.slot),
        )
    }

    /// The nearest box in the containing block chain, this one included, that the wheel can scroll along the axis, if
    /// no box before it keeps the scrolls along that axis to itself, and where there is none, whether the chain passes
    /// those scrolls on past its end.
    pub fn first_wheel_scrollable_box_along_axis_in_containing_block_chain(
        self,
        vertical: bool,
    ) -> (Option<Self>, bool) {
        let (slot, chain_passes_scrolls_on) =
            crate::painting::ffi::first_wheel_scrollable_box_along_axis_in_containing_block_chain(
                self.host(),
                self.slot,
                vertical,
            );
        (self.with_slot(slot), chain_passes_scrolls_on)
    }

    /// The element the box is the box of, if any.
    pub fn element(self) -> Option<NonNull<NodeCell>> {
        let (main_thread, document, host) = self.main_thread_document_and_host(self.cx);
        let rows = host.fresh_rows(forced_read());
        let node = crate::dom::box_description::dom_node_of_row(&main_thread, document, &rows, self.slot)?;
        node.is_element().then(|| NonNull::from(node.cell()))
    }

    /// What an auto scroll of a selection drag over the scrollport of the box does with the pointer at `mouse`, in the
    /// coordinates of the viewport, which is `viewport_size` large.
    pub fn auto_scroll_step(self, viewport_size: FfiCssPixelSize, mouse: CssPixelPoint) -> Option<AutoScrollStep> {
        let (main_thread, document, host) = self.main_thread_document_and_host(self.cx);
        let viewport_mapping = viewport_mapping_of(&main_thread, host, document);
        crate::layout::script_entries::auto_scroll_step(host, self.slot, &viewport_mapping, &viewport_size, mouse)
    }

    pub fn page_scroll_distance(self) -> CssPixels {
        let (_, document, host) = self.main_thread_document_and_host(self.cx);
        let step = host.read_rows(forced_read(), true, |rows| {
            if !rows.paintable_row_is_populated(self.slot) {
                return None;
            }
            let scrollport = paintable_geometry::page_padding_box_rect(rows, self.slot).on_page();
            Some(crate::painting::scroll_snap::page_scroll_step(rows, self.slot, scrollport).y)
        });
        if let Some(step) = step {
            return step;
        }
        let height = if self.is_viewport() {
            viewport_rect(document).height
        } else {
            CssPixels::default()
        };
        crate::painting::scroll_snap::page_step_for_length(height)
    }

    pub(crate) fn page_padding_box_rect(self) -> PageRect {
        crate::layout::script_entries::page_padding_box_rect(self.host(), self.slot)
    }
}

/// Where a mouse event is relative to its target.
#[derive(Clone, Copy, Default)]
pub struct PositionInEventTarget {
    /// https://drafts.csswg.org/cssom-view/#dom-mouseevent-offsetx
    pub offset: CssPixelPoint,
    /// https://w3c.github.io/pointerevents/#dom-mouseevent-layerx
    pub layer: CssPixelPoint,
}

/// What the coordinates of a mouse event are computed from: the committed layout of the active document of a navigable.
pub struct MouseEventGeometry<'a> {
    main_thread: &'a MainThread<'a>,
    host: Option<&'a DocumentHost>,
    viewport_mapping: ResolvedViewportMapping,
    /// The values of the scrollX and scrollY attributes of the document's Window, or zero without a navigable.
    pub scroll_offset: CssPixelPoint,
}

impl<'a> MouseEventGeometry<'a> {
    /// The geometry of `document`, as of the layout it has.
    pub(crate) fn of_document(main_thread: &'a MainThread<'a>, document: NodeRef) -> Self {
        let host = host_if_made(document);
        // NB: Making a viewport mapping brings the document's visual context tree up to date, which can compact it and
        //     move a box's visual context to other nodes, so the visual contexts of the boxes are read after it.
        let viewport_mapping = host.map_or_else(ResolvedViewportMapping::unmapped, |host| {
            viewport_mapping_of(main_thread, host, document)
        });
        let viewport = viewport_rect(document);
        Self {
            main_thread,
            host,
            viewport_mapping,
            scroll_offset: CssPixelPoint::new(viewport.x, viewport.y),
        }
    }

    /// The offset of an event at `viewport_position` whose target has the box in `slot`, or none if that box is not
    /// committed.
    pub(crate) fn offset_in_box(&self, slot: NodeSlotId, viewport_position: CssPixelPoint) -> Option<CssPixelPoint> {
        mouse_event_offset_in_box(self.host?, slot, &self.viewport_mapping, viewport_position)
    }

    /// Where an event at `viewport_position` whose target has the box in `slot` is relative to that target.
    pub fn position_in_box(&self, slot: NodeSlotId, viewport_position: CssPixelPoint) -> PositionInEventTarget {
        PositionInEventTarget {
            offset: self.offset_in_box(slot, viewport_position).unwrap_or(viewport_position),
            layer: self.position_in_layer(slot, viewport_position),
        }
    }

    /// Where an event at `viewport_position` that is dispatched to `target`, a node of the document, is relative to that
    /// target, or none if the target has no layout node, or is of another document.
    pub fn position_in_target(
        &self,
        target: &NodeCell,
        viewport_position: CssPixelPoint,
    ) -> Option<PositionInEventTarget> {
        let host = self.host?;
        let target = NodeRef::from_cell(target, self.main_thread);
        if !host_if_made(target.document()).is_some_and(|other| core::ptr::eq(other, host)) {
            return None;
        }
        let slot = if target.is_document() {
            host.row_identities(forced_read()).bound_viewport_row()?
        } else {
            layout_node(self.main_thread, host, target)?
        };
        Some(self.position_in_box(slot, viewport_position))
    }

    /// The layerX and layerY, not yet whole numbers, of an event at `viewport_position` whose target has the box in
    /// `slot`.
    /// https://w3c.github.io/pointerevents/#dom-mouseevent-layerx
    fn position_in_layer(&self, slot: NodeSlotId, viewport_position: CssPixelPoint) -> CssPixelPoint {
        // The horizontal offset from the nearest ancestor element which is a stacking context, is positioned, or paints
        // in the positioned phase when painting a stacking context.
        // INTEROP: That element can be the target itself. The offset is the distance in the page, with all transforms
        //          applied, from the corner of the border box of the element, wherever the element is scrolled to.
        let layer_origin = self.host.and_then(|host| {
            host.read_rows(forced_read(), false, |rows| {
                let layer = core::iter::successors(Some(slot), |&slot| rows.node_parent_if_live(slot))
                    .take_while(|&slot| rows.node_kind_if_live(slot) != Some(NodeKind::Viewport))
                    .find(|&slot| {
                        rows.paintable_row_is_populated(slot)
                            && (style_queries::is_positioned(rows, slot)
                                || rows.paintable_data(slot).establishes_stacking_context())
                    })?;
                let corner = PageRect::from_location_and_size(
                    paintable_geometry::page_first_fragment_border_box_rect(rows, layer).location(),
                    CssPixelSize::default(),
                );
                let origin = self
                    .viewport_mapping
                    .mapping()
                    .rect_to_viewport(rows, layer, corner, ViewportSpace::LayoutViewport)
                    .location();
                Some(origin)
            })
        });
        match layer_origin {
            Some(origin) => CssPixelPoint::new(viewport_position.x - origin.x, viewport_position.y - origin.y),
            None => viewport_position.translated(self.scroll_offset.x, self.scroll_offset.y),
        }
    }

    /// The position in the viewport of the content navigable that the box in `slot` shows, of `position` in the visual
    /// viewport of the document, or none if that box shows no content navigable. A position that `pointer` hits is also
    /// none where it hits the container itself. The document in it has the natural size `natural_size`.
    pub(crate) fn position_in_content_navigable(
        &self,
        slot: NodeSlotId,
        natural_size: &FfiNaturalSize,
        position: CssPixelPoint,
        pointer: ContentNavigablePointer,
    ) -> Option<CssPixelPoint> {
        let host = self.host?;
        let shows_content_navigable = host.row_identities(forced_read()).row_facts(slot)?.kind
            == NodeKind::NavigableContainerViewport
            && render_state_has_paintable_row(host, slot);
        if !shows_content_navigable {
            return None;
        }
        let (context, content_box, rect) = host.read_rows(forced_read(), false, |rows| {
            (
                PlacedContext::of_box(rows, slot),
                paintable_geometry::page_rect_or_default(rows, slot),
                paintable_geometry::content_navigable_rect_or_default(rows, slot, natural_size),
            )
        });
        let page_point = self
            .viewport_mapping
            .mapping()
            .point_to_page(context, position, ViewportSpace::VisualViewport, ClipBehavior::Ignore)
            .map_or(position, to_css_point);
        let page_point = PagePoint::new(page_point);
        if pointer == ContentNavigablePointer::Hits
            && paintable_geometry::point_misses_fitted_content_navigable(page_point, content_box, rect)
        {
            return None;
        }
        Some(page_point.offset_from(rect.location()))
    }
}

/// How a pointer relates to the document in a navigable container that its position is mapped into.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ContentNavigablePointer {
    /// The pointer goes to what lies at its position.
    Hits,
    /// The document already has the pointer, wherever it moves.
    IsHeld,
}

/// Runs `body` with the geometry that the coordinates of the mouse events in `document` are computed from. Layout is
/// used as it is, which is that of the hit test that found the targets, or as the caller brought it up to date.
pub fn with_mouse_event_geometry<R>(
    cx: impl OnMainThread,
    document: &NodeCell,
    body: impl FnOnce(&MouseEventGeometry<'_>) -> R,
) -> R {
    let (main_thread, document) = crate::dom::bindings::main_thread_and_node(cx, document);
    body(&MouseEventGeometry::of_document(&main_thread, document))
}

/// Where a mouse event at `viewport_position` is relative to its target, or none if the target has no layout node. Brings
/// the layout of the target up to date.
pub fn mouse_event_position_in_target(
    cx: impl OnMainThread,
    target: &NodeCell,
    viewport_position: CssPixelPoint,
) -> Option<PositionInEventTarget> {
    let (mut main_thread, node) = crate::dom::bindings::may_run_script_and_node(cx, target);
    update_layout_if_needed_for_node(&mut main_thread, node, UpdateLayoutReason::MouseEventOffset);
    MouseEventGeometry::of_document(&main_thread, node.document()).position_in_target(target, viewport_position)
}

/// The offsetX and offsetY of a mouse event at `viewport_position` whose target has the box in `slot`, or none if that
/// box is not committed.
/// https://drafts.csswg.org/cssom-view/#dom-mouseevent-offsetx
fn mouse_event_offset_in_box(
    host: &DocumentHost,
    slot: NodeSlotId,
    viewport_mapping: &ResolvedViewportMapping,
    viewport_position: CssPixelPoint,
) -> Option<CssPixelPoint> {
    // INTEROP: SVG content has no padding edge. Its offset is relative to the outermost svg element around it.
    let slot = host.read_rows(forced_read(), false, |rows| style_queries::closest_css_box(rows, slot));
    if !render_state_has_paintable_row(host, slot) {
        return None;
    }
    // The position where the event occurred, ignoring the transforms that apply to the element and its ancestors,
    // relative to the origin of the padding edge of the target node.
    let context = host.read_rows(forced_read(), false, |rows| PlacedContext::of_box(rows, slot));
    let position = viewport_mapping
        .mapping()
        .point_to_page(
            context,
            viewport_position,
            ViewportSpace::LayoutViewport,
            ClipBehavior::Ignore,
        )
        .map_or(viewport_position, to_css_point);
    let origin = crate::painting::ffi::inline_paintable_first_piece_position(host, slot).unwrap_or_else(|| {
        host.read_rows(forced_read(), false, |rows| {
            paintable_geometry::page_first_fragment_padding_box_rect(rows, slot).location()
        })
    });
    Some(PagePoint::new(position).offset_from(origin))
}

// https://drafts.csswg.org/css-scroll-snap-1/#re-snap
// If the scroll container was snapped before the content change and those same snap areas still exist (e.g. their
// associated elements were not deleted), the scroll container must be re-snapped to those same snap areas after the
// content change.
/// Records the snap areas the scroll container `id` of `document` is snapped to as `destination` selected them.
pub fn record_snapped_areas(
    cx: impl OnMainThread,
    document: &NodeCell,
    id: &FfiAsyncScrollNodeStableId,
    destination: &SnapDestination,
) {
    let (mut main_thread, document) = crate::dom::bindings::main_thread_and_node(cx, document);
    let areas = &destination.snapped_areas;
    crate::css::scroll_state::record_snapped_areas(
        &mut main_thread,
        document,
        id,
        &areas.x,
        &areas.y,
        destination.evaluated_x,
        destination.evaluated_y,
    );
}

// https://drafts.csswg.org/css-conditional-5/#scrolled
// A relative scroll, made by the user or by a relative scrolling API, sets the direction scroll-state(scrolled) reads.
// An absolute one leaves it as it is.
pub fn record_relative_scroll(
    cx: OnMainThreadByContract,
    document: &NodeCell,
    id: FfiAsyncScrollNodeStableId,
    delta: CssPixelPoint,
) {
    if delta.is_zero() {
        return;
    }
    let Some(scroll_box) = ScrollBox::of(cx, document, id, ScrollBoxLookup::Committed) else {
        return;
    };
    let (mut main_thread, document, host) = scroll_box.main_thread_document_and_host(scroll_box.cx);
    crate::css::scroll_state::did_scroll_relatively(
        &mut main_thread,
        document,
        host,
        forced_read(),
        scroll_box.slot,
        delta,
    );
}

/// Whether a scroll with `behavior` of the box of `element`, if any, is smooth.
/// https://drafts.csswg.org/cssom-view/#scrolling-box
pub fn scrolls_smoothly(cx: impl OnMainThread, behavior: ScrollBehavior, element: Option<&NodeCell>) -> bool {
    if behavior == ScrollBehavior::Auto
        && let Some(element) = element
    {
        let (main_thread, element) = crate::dom::bindings::main_thread_and_node(cx, element);
        if let Some(style) = element
            .read(&main_thread)
            .as_element()
            .and_then(|element| element.installed_style())
        {
            return style.computed_values().misc_interaction().scroll_behavior
                == crate::css::css_enums::scroll_behavior::SMOOTH;
        }
    }
    behavior == ScrollBehavior::Smooth
}

pub use crate::layout::script_entries::FfiAutoScrollStep as AutoScrollStep;

/// The container of the node navigable of `document`, if it has one.
pub fn navigable_container_of(cx: impl OnMainThread, document: &NodeCell) -> Option<NonNull<NodeCell>> {
    let (_, document) = crate::dom::bindings::main_thread_and_node(cx, document);
    container_of_node_navigable(document).map(|container| NonNull::from(container.cell()))
}

/// How a scroll of a box of a document brings its layout up to date.
#[derive(Clone, Copy)]
pub enum ScrollLayoutUpdate {
    ElementScroll,
    ViewportScroll,
    KeyScroll,
    AutoScroll,
    MiddleButtonPress,
    ScrollIntoView,
    WindowScroll,
}

/// Brings the layout of the document of `node` up to date for a scroll of one of its boxes.
pub fn update_layout_for_scroll(cx: impl OnMainThread, node: &NodeCell, update: ScrollLayoutUpdate) {
    let (mut main_thread, node) = crate::dom::bindings::may_run_script_and_node(cx, node);
    let document = node.document();
    let reason = match update {
        ScrollLayoutUpdate::ElementScroll => UpdateLayoutReason::ElementScroll,
        ScrollLayoutUpdate::ViewportScroll => UpdateLayoutReason::NavigableViewportScroll,
        ScrollLayoutUpdate::KeyScroll => UpdateLayoutReason::EventHandlerHandleKeyDown,
        ScrollLayoutUpdate::AutoScroll => UpdateLayoutReason::AutoScrollSelection,
        ScrollLayoutUpdate::MiddleButtonPress => UpdateLayoutReason::EventHandlerHandleMouseDown,
        ScrollLayoutUpdate::ScrollIntoView => UpdateLayoutReason::ElementScrollIntoView,
        ScrollLayoutUpdate::WindowScroll => {
            update_layout_that_sizes_viewport_of(&mut main_thread, document);
            UpdateLayoutReason::WindowScroll
        }
    };
    if matches!(update, ScrollLayoutUpdate::ScrollIntoView) {
        update_layout_for_scroll_into_view(&mut main_thread, node);
        return;
    }
    update_layout(&mut main_thread, document, reason);
    if matches!(update, ScrollLayoutUpdate::ElementScroll) {
        lay_out_skipped_contents_for_read(&mut main_thread, document, [node], reason);
    }
}

/// Whether `node` has a layout box, as DOM::Node::has_layout_box() reads it.
pub fn has_layout_box(cx: impl OnMainThread, node: &NodeCell) -> bool {
    let (main_thread, node) = crate::dom::bindings::main_thread_and_node(cx, node);
    node.read(&main_thread).core().has_layout_box()
}

/// Brings the layout of the document of `target` up to date to scroll `target` into view.
///
/// Can allocate and run layout. Runs no script, and leaves the tree as it is.
pub(crate) fn update_layout_for_scroll_into_view(main_thread: &mut MayRunScript<'_>, target: NodeRef) {
    let document = target.document();
    update_layout(main_thread, document, UpdateLayoutReason::ElementScrollIntoView);
    // INTEROP: The elements with content-visibility: auto around the target show their contents before it scrolls into
    //          view, as in other engines. The target could otherwise be past the end of an element that is as large as
    //          its contain-intrinsic-size says, and scrolling there could leave that element far away from the viewport.
    if show_auto_content_visibility_around(main_thread, target) {
        update_layout(main_thread, document, UpdateLayoutReason::ElementScrollIntoView);
    }
}

/// Whether `element` has a box that can scroll into view. Layout must be up to date.
/// https://drafts.csswg.org/cssom-view/#dom-element-scrollintoview
pub fn has_box_to_scroll_into_view(cx: impl OnMainThread, element: &NodeCell) -> bool {
    // If the element does not have any associated box, or is not available to user-agent features [...]
    let (main_thread, element) = crate::dom::bindings::main_thread_and_node(cx, element);
    element.read(&main_thread).core().has_layout_box()
        && !is_in_content_visibility_hidden_skipped_contents(&main_thread, element)
}

/// The positions that the scroll-snap-align of `element` asks for in its block and inline axes, where it has one.
// INTEROP: A scrollIntoView() call that leaves block or inline out aligns the element by its scroll-snap-align in that
//          axis, as other engines do, even when its scroll container does not snap.
pub fn scroll_snap_align_positions(
    cx: impl OnMainThread,
    element: &NodeCell,
) -> (Option<ScrollIntoViewAlignment>, Option<ScrollIntoViewAlignment>) {
    let (main_thread, element) = crate::dom::bindings::main_thread_and_node(cx, element);
    snap_align_positions(&main_thread, element)
}

/// https://drafts.csswg.org/css-scroll-snap-1/#scroll-snap-align
pub(crate) fn snap_align_positions(
    main_thread: &MainThread<'_>,
    element: NodeRef,
) -> (Option<ScrollIntoViewAlignment>, Option<ScrollIntoViewAlignment>) {
    use crate::css::css_enums::scroll_snap_align;
    let Some(style) = element
        .read(main_thread)
        .as_element()
        .and_then(|element| element.installed_style())
    else {
        return (None, None);
    };
    let position = |align: u8| match align {
        scroll_snap_align::START => Some(ScrollIntoViewAlignment::Start),
        scroll_snap_align::CENTER => Some(ScrollIntoViewAlignment::Center),
        scroll_snap_align::END => Some(ScrollIntoViewAlignment::End),
        _ => None,
    };
    let misc = style.computed_values().misc_interaction();
    (
        position(misc.scroll_snap_align_block),
        position(misc.scroll_snap_align_inline),
    )
}

/// Whether the layout of `document` is up to date and not being updated, so that a snap position can be selected.
pub fn layout_is_usable(cx: impl OnMainThread, document: &NodeCell) -> bool {
    let (_, document) = crate::dom::bindings::main_thread_and_node(cx, document);
    layout_is_up_to_date(document) && !is_running_update_layout(document)
}

/// Brings the layout of `document` up to date, for the media queries of a document in a frame of it.
pub fn update_layout_for_media_queries_of_a_frame(cx: impl OnMainThread, document: &NodeCell) {
    let (mut main_thread, document) = crate::dom::bindings::may_run_script_and_node(cx, document);
    update_layout(&mut main_thread, document, UpdateLayoutReason::MediaQueryListMatches);
}

/// The cell of the media query lists of `document`, or none where script made none.
pub fn media_query_lists(cx: impl OnMainThread, document: &NodeCell) -> Option<NonNull<c_void>> {
    let (_, document) = crate::dom::bindings::main_thread_and_node(cx, document);
    document.document_core().media_query_lists().get()
}

/// Has `document` keep `media_query_lists`, the cell of its media query lists.
pub fn set_media_query_lists(cx: impl OnMainThread, document: &NodeCell, media_query_lists: NonNull<c_void>) {
    let (_, document) = crate::dom::bindings::main_thread_and_node(cx, document);
    document.document_core().media_query_lists().set(media_query_lists);
}

/// Has the next rendering update of `document` evaluate its media query lists.
pub fn set_needs_media_query_list_evaluation(cx: impl OnMainThread, document: &NodeCell) {
    let (_, document) = crate::dom::bindings::main_thread_and_node(cx, document);
    document.document_core().set_needs_media_query_list_evaluation();
}
