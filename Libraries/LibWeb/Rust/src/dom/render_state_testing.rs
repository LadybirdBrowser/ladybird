/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What tests ask of the render state of a document through Internals: its traces, switches of its layout, and what
//! the clock lanes of the document presented.

use crate::animations::element_animations::record_memory_size;
use crate::css::color_resolution::Rgba;
use crate::css::css_enums::overflow;
use crate::css::css_pixels::{CssPixelPoint, CssPixelRect, CssPixels};
use crate::css::rule::{NativeRuleList, NativeRuleType};
use crate::css::serialize::TextSink;
use crate::css::style::document_style;
use crate::css::style::engine_calls::{self, with_engine};
use crate::css::style::fast_hash::FastMap;
use crate::css::style::memory_report::{MemoryOwner, MemoryReport};
use crate::css::style::non_author_sheets::{NonAuthorOrigin, non_author_sheets};
use crate::css::style::reaction_application;
use crate::css::style::records_dump::StyleRecordsDump;
use crate::css::style::scope_sheets::{FfiScopeSheets, for_each_sheet};
use crate::css::style::style_nodes::node_for_style_node;
use crate::css::style::style_update::{self, StyleUpdateStatistics};
use crate::css::style::tree::StyleNodeID;
use crate::css::style_sheet::NativeStyleSheet;
use crate::dom::cssom_view::{forced_read, host_of, layout_node, page_scales};
use crate::dom::document::{UpdateLayoutReason, begin_layout_read, inclusive_descendant_navigables};
use crate::dom::document_highlights::update_highlight_states_if_needed;
use crate::dom::element::Element;
use crate::dom::inspector_overlays::{InspectorOverlayKind, put_highlight, remove_overlays};
use crate::dom::node::NodeCell;
use crate::dom::node_core::NodeType;
use crate::dom::node_ref::NodeRef;
use crate::dom::tree::for_each_shadow_including_descendant;
use crate::heap_size::HeapSizer;
use crate::html::navigable::{LocalNavigableRef, rooted_navigable};
use crate::html::navigable_container::node_navigable;
use crate::layout::node_data::{GENERATED_FOR_AFTER, GENERATED_FOR_BEFORE, GENERATED_FOR_MARKER};
use crate::layout::row_reads::{RowIdentities, RowSnapshot};
use crate::painting::display_list::dump::compositor_animations;
use crate::painting::ffi::read_arena;
use crate::painting::layout_tree_dump::layout_tree_dump;
use crate::painting::paint_passes::prepare_paint_properties;
use crate::painting::paint_read::PaintRead;
use crate::painting::paintable_data::{SELECTION_STATE_END, SELECTION_STATE_START, SELECTION_STATE_START_AND_END};
use crate::painting::stacking_context::verify::verification_report;
use crate::painting::visual_context::dump::dump_box_visual_context_nodes;
use crate::painting::{recorded_scrolling, recording_slot};
use crate::render_state::{self, BegunRead, DocumentHost, FfiClockLaneState, FfiScrollOffset};
use crate::stage::{MainThread, OnMainThread};
use libcompositing_rust::scrolling::FirstWheelStepRouteForTesting;
use libgfx_rust::FloatPoint;
use std::collections::HashSet;

/// Answers `ask` of the host of the render state of `document`, or the default for a document a style engine does not
/// track.
fn with_host<R: Default>(cx: impl OnMainThread, document: &NodeCell, ask: impl FnOnce(&DocumentHost) -> R) -> R {
    let (main_thread, document) = crate::dom::bindings::main_thread_and_node(cx, document);
    host_of(&main_thread, document).map_or_else(R::default, ask)
}

/// Answers `ask` of the document of `node`, its host and a read of its render state, or none where the document has no
/// committed box of its viewport.
fn of_rendered_document<R>(
    cx: impl OnMainThread,
    node: &NodeCell,
    ask: impl FnOnce(&mut MainThread<'_>, NodeRef, &DocumentHost, &BegunRead) -> R,
) -> Option<R> {
    let (mut main_thread, node) = crate::dom::bindings::main_thread_and_node(cx, node);
    let document = node.document();
    if !document.cpp_flags().is_rendered() {
        return None;
    }
    let host = document.document_core().style_engine_host()?;
    let read = host.begun_read_of_script_call(forced_read());
    Some(ask(&mut main_thread, document, host, read))
}

/// Deliberately tears down every layout node of `document`, so that the builder's full-tree path makes the next ones.
pub fn tear_down_layout_tree(cx: impl OnMainThread, document: &NodeCell) {
    let (mut main_thread, document) = crate::dom::bindings::main_thread_and_node(cx, document);
    crate::layout::tear_down_layout_tree(&mut main_thread, document);
}

/// Has the next layout of `document` build its whole layout tree.
pub fn request_full_layout_tree_update(cx: impl OnMainThread, document: &NodeCell) {
    with_host(
        cx,
        document,
        crate::layout::layout_changes::set_needs_full_layout_tree_update,
    );
}

/// Brings the layout of the document of `node` up to date.
pub fn update_layout(cx: impl OnMainThread, node: &NodeCell) {
    let (mut main_thread, node) = crate::dom::bindings::may_run_script_and_node(cx, node);
    crate::dom::document::update_layout(&mut main_thread, node.document(), UpdateLayoutReason::Debugging);
}

/// The dump of the layout tree of `node` as it is, or none where it has no layout node.
pub fn dump_layout_tree(cx: impl OnMainThread, node: &NodeCell) -> Option<ak::Utf16String> {
    let (mut main_thread, node) = crate::dom::bindings::main_thread_and_node(cx, node);
    layout_tree_dump(&mut main_thread, node, false)
}

/// The used value of 'overflow-x' of the viewport of `document`, once its layout is up to date.
pub fn viewport_overflow_x(cx: impl OnMainThread, document: &NodeCell) -> &'static str {
    let (mut main_thread, document) = crate::dom::bindings::may_run_script_and_node(cx, document);
    crate::dom::document::update_layout(&mut main_thread, document, UpdateLayoutReason::Debugging);
    let host = document
        .document_core()
        .style_engine_host()
        .expect("the document has layout");
    let viewport = host
        .row_identities(forced_read())
        .bound_viewport_row()
        .expect("the viewport has a box");
    let value = host.read_rows(forced_read(), false, |rows| {
        rows.node_style_if_live(viewport)
            .expect("the viewport has a style")
            .overflow_x()
    });
    match value {
        overflow::AUTO => "auto",
        overflow::CLIP => "clip",
        overflow::HIDDEN => "hidden",
        overflow::SCROLL => "scroll",
        _ => "visible",
    }
}

/// The color scheme of the canvas of `document`, whose page prefers `preferred`, once its layout is up to date.
pub fn canvas_color_scheme(cx: impl OnMainThread, document: &NodeCell, preferred: u8) -> &'static str {
    update_layout(cx, document);
    let (_, document) = crate::dom::bindings::main_thread_and_node(cx, document);
    let (_, read) = begin_layout_read(document);
    match document_style::canvas_color_scheme(document, read, preferred) {
        document_style::DARK => "dark",
        document_style::LIGHT => "light",
        _ => "auto",
    }
}

/// The local root of the navigable of `document`, once the highlights of `document` are up to date.
fn local_root_with_current_highlights(cx: impl OnMainThread, document: &NodeCell) -> Option<LocalNavigableRef> {
    let (mut main_thread, document) = crate::dom::bindings::main_thread_and_node(cx, document);
    let (_, read) = begin_layout_read(document);
    update_highlight_states_if_needed(&mut main_thread, document, read);
    Some(node_navigable(document)?.local_root())
}

/// Whether the frame that shows `document` is to be painted again.
pub fn needs_repaint(cx: impl OnMainThread, document: &NodeCell) -> bool {
    local_root_with_current_highlights(cx, document).is_some_and(LocalNavigableRef::needs_repaint)
}

/// Whether the frame that shows `document` is to record its display list again.
pub fn needs_display_list_record(cx: impl OnMainThread, document: &NodeCell) -> bool {
    local_root_with_current_highlights(cx, document).is_some_and(LocalNavigableRef::needs_to_record_display_list)
}

/// Highlights `node` as the inspector does, or nothing of `document`.
pub fn set_highlighted_node(cx: impl OnMainThread, document: &NodeCell, node: Option<&NodeCell>) {
    let (mut main_thread, target) = crate::dom::bindings::main_thread_and_node(cx, node.unwrap_or(document));
    if node.is_some() {
        put_highlight(&mut main_thread, target, None);
    } else {
        remove_overlays(&mut main_thread, target, InspectorOverlayKind::Highlight, 0);
    }
}

/// Has the next frame build the visual contexts of `document` anew, if it has a committed box of its viewport.
pub fn rebuild_visual_contexts(cx: impl OnMainThread, document: &NodeCell) {
    let (mut main_thread, document) = crate::dom::bindings::main_thread_and_node(cx, document);
    if document.cpp_flags().is_rendered() {
        reaction_application::rebuild_visual_contexts(&mut main_thread, document);
    }
}

/// Brings the layout of `document` and then its paint and hit testing properties up to date.
pub fn update_visual_contexts(cx: impl OnMainThread, document: &NodeCell) {
    update_layout(cx, document);
    of_rendered_document(cx, document, |main_thread, _, host, read| {
        prepare_paint_properties(main_thread, host, read);
    });
}

/// The device pixels per CSS pixel of the page of `document`.
fn device_pixels_per_css_pixel(cx: impl OnMainThread, document: &NodeCell) -> f64 {
    let (_, document) = crate::dom::bindings::main_thread_and_node(cx, document);
    page_scales(document).device_pixels_per_css_pixel
}

/// The device pixel at the position in CSS pixels, as the input of a page of `document` names it.
fn device_position(cx: impl OnMainThread, document: &NodeCell, (x, y): (f64, f64)) -> FloatPoint {
    let device_pixels_per_css_pixel = device_pixels_per_css_pixel(cx, document);
    let device_pixel =
        |value| (CssPixels::nearest_value_for(value).to_double() * device_pixels_per_css_pixel) as i32 as f32;
    FloatPoint {
        x: device_pixel(x),
        y: device_pixel(y),
    }
}

/// Makes the layout passes of `document` lay out in parallel where they can.
pub fn force_parallel_layout(cx: impl OnMainThread, document: &NodeCell) {
    with_host(cx, document, crate::layout::layout_changes::force_parallel_layout);
}

/// Makes the layout passes of `document` check each layout they reuse against a fresh one.
pub fn verify_reused_layouts(cx: impl OnMainThread, document: &NodeCell) {
    with_host(cx, document, crate::layout::layout_changes::verify_reused_layouts);
}

/// Makes the render state of `document` panic answering this call.
pub fn panic_render_state(cx: impl OnMainThread, document: &NodeCell) {
    with_host(cx, document, crate::render_state::devtools::panic_for_testing);
}

/// Traces the layout passes of `document`, and the builds of its layout tree where `tree_builds`.
pub fn begin_layout_trace(cx: impl OnMainThread, document: &NodeCell, tree_builds: bool) {
    with_host(cx, document, |host| {
        crate::layout::trace::begin_layout_trace(host, document, tree_builds);
    });
}

/// What the layout passes of `document` traced since the trace began, which the trace forgets.
pub fn take_layout_trace(cx: impl OnMainThread, document: &NodeCell) -> String {
    with_host(cx, document, |host| {
        crate::layout::trace::take_layout_trace(host, forced_read())
    })
}

/// Starts or stops tracing the display list recordings of `document`.
pub fn set_recording_trace_enabled(cx: impl OnMainThread, document: &NodeCell, enabled: bool) {
    with_host(cx, document, |host| {
        crate::painting::paint_changes::set_recording_trace_enabled(host, enabled);
    });
}

/// The traces of the display list recordings of `document`, which it forgets.
pub fn take_recording_traces(cx: impl OnMainThread, document: &NodeCell) -> String {
    with_host(cx, document, crate::painting::ffi::take_recording_traces)
}

/// Traces the updates of the visual context tree of `document`.
pub fn begin_visual_context_trace(cx: impl OnMainThread, document: &NodeCell) {
    with_host(cx, document, crate::painting::paint_changes::begin_visual_context_trace);
}

/// Answers `ask` of the host of the render state of the node document of `element` and the style node of `element`, or
/// the default for an element without one.
fn with_style_node<R: Default>(
    cx: impl OnMainThread,
    element: &NodeCell,
    ask: impl FnOnce(&DocumentHost, StyleNodeID) -> R,
) -> R {
    let (main_thread, element) = crate::dom::bindings::main_thread_and_node(cx, element);
    let Some(style_node) = element.read(&main_thread).core().style_node_id() else {
        return R::default();
    };
    host_of(&main_thread, element).map_or_else(R::default, |host| ask(host, style_node))
}

/// The serialization of the sRGB value of a color as `0xAARRGGBB`.
fn serialize_argb(argb: u32, sink: &mut TextSink) {
    let [a, r, g, b] = argb.to_be_bytes();
    Rgba { r, g, b, a }.serialize_a_srgb_value(sink);
}

/// The serialization of the theme color of `document`.
pub fn theme_color(cx: impl OnMainThread, document: &NodeCell) -> ak::Utf16String {
    let (mut main_thread, document) = crate::dom::bindings::main_thread_and_node(cx, document);
    let mut sink = TextSink::new();
    crate::html::meta::theme_color(&mut main_thread, document).serialize_a_srgb_value(&mut sink);
    sink.into_utf16_string()
}

/// What the lane of the frame `document` presented last does.
pub fn clock_lane_state(cx: impl OnMainThread, document: &NodeCell) -> &'static str {
    match with_host(cx, document, render_state::clock_lane_state_for_testing) {
        FfiClockLaneState::None => "none",
        FfiClockLaneState::Ticking => "ticking",
        FfiClockLaneState::Parked => "parked",
        FfiClockLaneState::Hovering => "hovering",
    }
}

/// Whether the lane of a frame `document` sampled after the one it presented last has yet to come together.
pub fn clock_lane_is_coming(cx: impl OnMainThread, document: &NodeCell) -> bool {
    with_host(cx, document, render_state::clock_lane_is_coming_for_testing)
}

/// Hands the lanes of `document` a tick at `frame_time_nanoseconds`, at which the compositor had scrolled the scroll
/// node of `scroller`, the document for its viewport, to `x`, `y`, if given.
pub fn inject_clock_tick(
    cx: impl OnMainThread,
    document: &NodeCell,
    frame_time_nanoseconds: i64,
    scroll_offset: Option<(&NodeCell, f64, f64)>,
) {
    let scroll_offset = scroll_offset.map(|(scroller, x, y)| FfiScrollOffset {
        scroller: crate::dom::cssom_view::unique_id_of(cx, scroller),
        x,
        y,
    });
    with_host(cx, document, |host| {
        render_state::inject_clock_tick_for_testing(host, frame_time_nanoseconds, scroll_offset);
    });
}

/// Hands the clock lanes of `document` the pointer at `x`, `y` in CSS pixels with `buttons` held, beside the mouse
/// event `input_event_id`, or none for 0, and ticks them at `frame_time_nanoseconds`.
pub fn inject_pointer(
    cx: impl OnMainThread,
    document: &NodeCell,
    (x, y): (f64, f64),
    buttons: u32,
    frame_time_nanoseconds: i64,
    input_event_id: u64,
) {
    let scale = device_pixels_per_css_pixel(cx, document);
    let (x, y) = ((x * scale) as f32, (y * scale) as f32);
    with_host(cx, document, |host| {
        render_state::inject_pointer_for_testing(host, x, y, buttons, frame_time_nanoseconds, input_event_id);
    });
}

/// Hands the clock lanes of `document` the pointer at `x`, `y` in CSS pixels, beside the mouse event
/// `input_event_id`, or none for 0, which their next tick hovers.
pub fn move_pointer(cx: impl OnMainThread, document: &NodeCell, (x, y): (f64, f64), input_event_id: u64) {
    let scale = device_pixels_per_css_pixel(cx, document);
    let (x, y) = ((x * scale) as f32, (y * scale) as f32);
    with_host(cx, document, |host| {
        render_state::move_pointer_for_testing(host, x, y, input_event_id);
    });
}

/// What a test holds of the next frame that flies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameHold {
    /// The claim of its style update by the Render thread.
    StyleClaim,
    /// Its style update.
    Style,
    /// Its recording.
    Recording,
}

/// Holds the part of the next frame that `hold` names until [`release_held_frame`].
pub fn hold_next_frame(_: impl OnMainThread, hold: FrameHold) {
    match hold {
        FrameHold::StyleClaim => recording_slot::hold_next_style_flight_claim_for_testing(),
        FrameHold::Style => recording_slot::hold_next_style_flight_for_testing(),
        FrameHold::Recording => recording_slot::hold_next_recording_for_testing(),
    }
}

/// Lets go of what [`hold_next_frame`] holds.
pub fn release_held_frame(_: impl OnMainThread) {
    recording_slot::release_held_recording_for_testing();
}

/// Hands the clock lanes of `document` the pointer leaving it, and ticks them at `frame_time_nanoseconds`.
pub fn inject_pointer_left(cx: impl OnMainThread, document: &NodeCell, frame_time_nanoseconds: i64) {
    with_host(cx, document, |host| {
        render_state::inject_pointer_left_for_testing(host, frame_time_nanoseconds);
    });
}

/// Hands the clock lanes of `document` that the pointer rests where the compositor's animations move what is under it,
/// and ticks them at `frame_time_nanoseconds`.
pub fn inject_pointer_rest(cx: impl OnMainThread, document: &NodeCell, frame_time_nanoseconds: i64) {
    with_host(cx, document, |host| {
        render_state::inject_pointer_rest_for_testing(host, frame_time_nanoseconds);
    });
}

/// The border box of `element` in the last frame a tick of a lane of its document presented, if any.
pub fn presented_border_box(cx: impl OnMainThread, element: &NodeCell) -> Option<CssPixelRect> {
    with_style_node(cx, element, render_state::presented_border_box_for_testing)
}

/// The scroll position of `element` the last frame a tick presented was recorded with, if any.
pub fn presented_scroll_offset(cx: impl OnMainThread, element: &NodeCell) -> Option<CssPixelPoint> {
    with_style_node(cx, element, render_state::presented_scroll_offset_for_testing)
}

/// The properties compositor animations drove on the box of `element` in the last frame a tick presented, if the frame
/// showed its border box.
pub fn presented_compositor_animations(cx: impl OnMainThread, element: &NodeCell) -> Option<Vec<&'static str>> {
    const PROPERTY_NAMES: [&str; 4] = ["opacity", "background-color", "filter", "transform"];
    let properties = with_style_node(
        cx,
        element,
        render_state::presented_compositor_animation_properties_for_testing,
    )?;
    Some(
        PROPERTY_NAMES
            .iter()
            .enumerate()
            .filter(|(index, _)| properties & (1 << index) != 0)
            .map(|(_, name)| *name)
            .collect(),
    )
}

/// The opacity of the box of `element` in the last frame a tick presented, if the frame showed its border box.
pub fn presented_opacity(cx: impl OnMainThread, element: &NodeCell) -> Option<f32> {
    with_style_node(cx, element, render_state::presented_opacity_for_testing)
}

/// The color of the box of `element`, or of its pseudo-element, in the last frame a tick presented, if a tick restyled
/// the box in it.
pub fn presented_color(
    cx: impl OnMainThread,
    element: &NodeCell,
    pseudo_element: Option<&ak::Utf16String>,
) -> Option<ak::Utf16String> {
    let generated_for = match pseudo_element {
        None => 0,
        Some(pseudo_element) if *pseudo_element == "::before" => GENERATED_FOR_BEFORE,
        Some(pseudo_element) if *pseudo_element == "::after" => GENERATED_FOR_AFTER,
        Some(pseudo_element) if *pseudo_element == "::marker" => GENERATED_FOR_MARKER,
        Some(_) => return None,
    };
    let argb = with_style_node(cx, element, |host, element| {
        render_state::presented_color_for_testing(host, element, generated_for)
    })?;
    let mut sink = TextSink::new();
    serialize_argb(argb, &mut sink);
    Some(sink.into_utf16_string())
}

/// The text the selection of `document` highlights, node by node, in the state the host paints, or where `presented`, in
/// the fork the lane of the document shows, if it has one, with the colors of its `::selection` styles.
pub fn selection(cx: impl OnMainThread, document: &NodeCell, presented: bool) -> ak::Utf16String {
    let (main_thread, document) = crate::dom::bindings::main_thread_and_node(cx, document);
    let rows = host_of(&main_thread, document)
        .map_or_else(Vec::new, |host| render_state::selection_for_testing(host, presented));
    let mut text: Vec<u16> = Vec::new();
    for (style_node, state, start, end, background_color, text_color) in rows {
        let Some(node) = node_for_style_node(document, style_node) else {
            continue;
        };
        if !text.is_empty() {
            text.extend(" | ".encode_utf16());
        }
        let mut piece = TextSink::new();
        let node = node.read(&main_thread);
        if matches!(node.node_type(), NodeType::TEXT_NODE | NodeType::CDATA_SECTION_NODE) {
            let data = node.data().units();
            let start = if state == SELECTION_STATE_START || state == SELECTION_STATE_START_AND_END {
                start.min(data.len())
            } else {
                0
            };
            let end = if state == SELECTION_STATE_END || state == SELECTION_STATE_START_AND_END {
                end.min(data.len())
            } else {
                data.len()
            };
            for index in start..end.max(start) {
                piece.push_code_unit(data.code_unit_at(index));
            }
        } else {
            piece.push_ascii("<");
            piece.push_string(&crate::dom::bindings::node_name(cx, node.cell()));
            piece.push_ascii(">");
        }
        if background_color != 0 || text_color != 0 {
            piece.push_ascii(" (");
            serialize_argb(text_color, &mut piece);
            piece.push_ascii(" on ");
            serialize_argb(background_color, &mut piece);
            piece.push_ascii(")");
        }
        text.extend(piece.into_utf16());
    }
    ak::Utf16String::from_utf16(&text)
}

/// Appends the code units of `units` to `text`.
fn push_units(text: &mut Vec<u16>, units: ak::Utf16StringUnits<'_>) {
    text.extend((0..units.len()).map(|index| units.code_unit_at(index)));
}

/// The element of `document` that the style node `style_node` stands for, if any.
fn element_for_style_node(main_thread: &MainThread<'_>, document: NodeRef, style_node: u32) -> Option<NodeRef> {
    node_for_style_node(document, style_node)
        .filter(|node| node.read(main_thread).node_type() == NodeType::ELEMENT_NODE)
}

/// The lowercased node name of `element`, then `#` and its ID if it has one, then `.` and each of its classes.
pub(crate) fn debug_description(main_thread: &MainThread<'_>, element: NodeRef) -> Vec<u16> {
    let mut text = Vec::new();
    let name: ak::Utf16String = crate::dom::bindings::html_uppercased_qualified_name(element).into();
    push_units(&mut text, name.to_ascii_lowercase().as_units());
    push_id_and_classes(
        &mut text,
        element.read(main_thread).as_element().expect("the node is an element"),
    );
    text
}

/// Appends `#` and the ID of `element` if it has one, then `.` and each of its classes.
fn push_id_and_classes(text: &mut Vec<u16>, element: Element<'_>) {
    if let Some(id) = element.id() {
        text.push(u16::from(b'#'));
        push_units(text, id.units());
    }
    for class_name in element.classes() {
        text.push(u16::from(b'.'));
        push_units(text, class_name.units());
    }
}

/// The style node of the document element of `document`, if any.
fn document_element_style_node(main_thread: &MainThread<'_>, document: NodeRef) -> Option<StyleNodeID> {
    let root = crate::dom::cssom_view::document_element(document)?;
    root.read(main_thread).core().style_node_id()
}

/// One line for each update of the visual context tree of `document` since the trace began, which stops tracing.
pub fn take_visual_context_trace(cx: impl OnMainThread, document: &NodeCell) -> ak::Utf16String {
    let (main_thread, document) = crate::dom::bindings::main_thread_and_node(cx, document);
    let lines = host_of(&main_thread, document).map_or_else(Vec::new, |host| {
        crate::painting::paint_changes::take_visual_context_trace(host, forced_read())
    });
    let mut text = Vec::new();
    for line in lines {
        if line.indented {
            text.extend("  ".encode_utf16());
        }
        match line
            .element
            .and_then(|element| element_for_style_node(&main_thread, document, element.raw()))
        {
            Some(element) => text.extend(debug_description(&main_thread, element)),
            None => text.extend(line.name_without_element.encode_utf16()),
        }
        text.extend(line.text.encode_utf16());
        text.push(u16::from(b'\n'));
    }
    ak::Utf16String::from_utf16(&text)
}

/// Each line of what the style engine holds for `document` disagrees in with a cold pass over the same inputs.
pub fn style_self_check(cx: impl OnMainThread, document: &NodeCell) -> Vec<String> {
    let (main_thread, document) = crate::dom::bindings::main_thread_and_node(cx, document);
    let Some(host) = host_of(&main_thread, document) else {
        return Vec::new();
    };
    let wait = forced_read();
    match document_element_style_node(&main_thread, document) {
        Some(root) => crate::css::style::reaction_application::self_check_report(host, wait, root),
        None => Vec::new(),
    }
}

/// Traces the passes of live style of `document`.
pub fn begin_style_trace(cx: impl OnMainThread, document: &NodeCell) {
    with_host(cx, document, |host| {
        crate::css::style::reaction_application::begin_style_trace(host, forced_read());
    });
}

/// One block for each pass of live style of `document` since the trace began, with a line for each element the pass
/// styled, which stops tracing.
pub fn take_style_trace(cx: impl OnMainThread, document: &NodeCell) -> ak::Utf16String {
    const EVENT_NAMES: [&str; 7] = [
        "rule index built",
        "rule index updated",
        "user agent rule index built",
        "selectors compiled",
        "style rules compiled",
        "sheet declarations interned",
        "sheet declarations shared",
    ];
    const PASS_NAMES: [&str; 6] = ["FULL", "PARTIAL", "COLD", "", "ANIMATION", "PROGRAM"];
    let (main_thread, document) = crate::dom::bindings::main_thread_and_node(cx, document);
    let Some(host) = host_of(&main_thread, document) else {
        return ak::Utf16String::from_utf16(&[]);
    };
    let wait = forced_read();
    let root = document_element_style_node(&main_thread, document);
    let entries = crate::css::style::reaction_application::take_style_trace(host, wait, root);
    let mut text: Vec<u16> = Vec::new();
    let mut occurrences_in_pass: std::collections::HashMap<Vec<u16>, u32> = std::collections::HashMap::new();
    for entry in entries {
        let kind = (entry >> 32) & 0xff;
        if kind == 7 {
            let event = (entry >> 40) & 0xff;
            let times = entry & 0xffff_ffff;
            text.extend(format!("  {}", EVENT_NAMES[event as usize - 1]).encode_utf16());
            if times > 1 {
                text.extend(format!(" x{times}").encode_utf16());
            }
            text.push(u16::from(b'\n'));
            continue;
        }
        if kind != 4 {
            occurrences_in_pass.clear();
            text.extend(format!("style {}\n", PASS_NAMES[kind as usize - 1]).encode_utf16());
            continue;
        }
        let Some(element) = element_for_style_node(&main_thread, document, entry as u32) else {
            continue;
        };
        let description = debug_description(&main_thread, element);
        text.extend("  ".encode_utf16());
        text.extend_from_slice(&description);
        let occurrence = occurrences_in_pass.entry(description).or_insert(0);
        *occurrence += 1;
        if *occurrence > 1 {
            text.extend(format!("@{occurrence}").encode_utf16());
        }
        let mut notes: Vec<&str> = Vec::new();
        match (entry >> 40) & 0xff {
            1 => notes.push("computed"),
            2 => notes.push("shared"),
            3 => notes.push("reused"),
            4 => notes.push("declined"),
            5 => notes.push("kept"),
            6 => notes.push("sampled"),
            7 => notes.push("sampled every group"),
            _ => {}
        }
        if entry & (1 << 48) != 0 {
            notes.push("changed");
        }
        if !notes.is_empty() {
            text.extend(format!(" ({})", notes.join(", ")).encode_utf16());
        }
        text.push(u16::from(b'\n'));
    }
    ak::Utf16String::from_utf16(&text)
}

/// What the layout of a document holds on the heap.
pub struct LayoutMemory {
    /// The name and the bytes of each owner of layout memory.
    pub owners: Vec<(&'static str, usize)>,
    /// The slots the arena's columns hold a row for.
    pub slots: usize,
    /// The slots that hold a live row.
    pub live_rows: usize,
}

/// What the layout of `document` holds on the heap, by owner.
pub fn layout_memory(cx: impl OnMainThread, document: &NodeCell) -> LayoutMemory {
    use crate::layout::memory_report::{LayoutMemoryOwner, layout_memory_report};
    let report = with_host(cx, document, |host| Some(layout_memory_report(host, forced_read()))).unwrap_or_default();
    LayoutMemory {
        owners: LayoutMemoryOwner::ALL
            .iter()
            .map(|owner| (owner.name(), report.bytes(*owner)))
            .collect(),
        slots: report.slots,
        live_rows: report.live_rows,
    }
}

/// Names the rules of `sheet` that decide for elements, each by its identity: a style rule by its selectors, and nested
/// declarations by those of the style rule they are in.
fn name_style_rules(sheet: &NativeStyleSheet, names: &mut Vec<(u64, Vec<u16>)>) {
    fn name_rules(
        sheet: &NativeStyleSheet,
        rules: &NativeRuleList,
        parent_name: Option<&ak::Utf16String>,
        names: &mut Vec<(u64, Vec<u16>)>,
    ) {
        for index in 0..rules.len() {
            let rule = rules.rule_at(index);
            let mut name = None;
            match rule.cssom_type() {
                NativeRuleType::Style => {
                    let selector_text = name.insert(rule.style_selector_text(Some(sheet.rules())));
                    names.push((rule.cssom_identity(), selector_text.to_utf16().into_owned()));
                }
                NativeRuleType::NestedDeclarations => {
                    if let Some(parent_name) = parent_name {
                        let mut text = parent_name.to_utf16().into_owned();
                        text.extend(" (nested declarations)".encode_utf16());
                        names.push((rule.cssom_identity(), text));
                    }
                }
                // An imported sheet's rules are the importing sheet's rules as far as the cascade is concerned, and
                // they are not in any style sheet list of their own, so nothing else would reach them.
                NativeRuleType::Import => {
                    if let Some(imported) = sheet.imported_sheet(rule.cssom_identity()) {
                        name_style_rules(&imported, names);
                    }
                }
                NativeRuleType::Keyframes => continue,
                _ => {}
            }
            if let Some(children) = rule.child_rules() {
                name_rules(sheet, children, name.as_ref().or(parent_name), names);
            }
        }
    }
    name_rules(sheet, sheet.rules(), None, names);
}

/// What the style engine of `document` matches, element by element, in the order the cascade applies it, one line for
/// each element that any rule matches. Rules of the user agent are left out: the page's own are what a test is about.
///
/// This is a snapshot of the engine's own answer rather than a comparison against a second matcher: a shape whose
/// matching changes shows up as a diff, and the expectation is readable enough to say whether the change was meant.
pub fn style_engine_matched_rules(cx: impl OnMainThread, document: &NodeCell) -> ak::Utf16String {
    let (main_thread, document) = crate::dom::bindings::main_thread_and_node(cx, document);
    let Some(host) = host_of(&main_thread, document) else {
        return ak::Utf16String::default();
    };

    let mut rule_names = Vec::new();
    non_author_sheets(document, NonAuthorOrigin::User, &mut |sheet| {
        name_style_rules(&sheet.rule_sheet(), &mut rule_names);
    });
    let mut name_sheets = |scope: NodeRef, which: FfiScopeSheets| {
        for_each_sheet(scope, which, &mut |sheet| {
            name_style_rules(&sheet.rule_sheet(), &mut rule_names);
        });
    };
    let mut elements = Vec::new();
    let mut nodes = Vec::new();
    name_sheets(document, FfiScopeSheets::Active);
    name_sheets(document, FfiScopeSheets::List);
    for_each_shadow_including_descendant(document, &mut |node| {
        if node.is_shadow_root() {
            name_sheets(node, FfiScopeSheets::Active);
            name_sheets(node, FfiScopeSheets::List);
        } else if node.read(&main_thread).as_element().is_some()
            && let Some(style_node) = node.style_node_id()
        {
            elements.push(node);
            nodes.push(style_node);
        }
    });

    let read = host.begun_read_of_script_call(forced_read());
    let (rule_names, matches) = with_engine(read, host, |engine| {
        // Names every rule identity the engine was given, so a disagreement can be reported as the selector that
        // caused it rather than as a number.
        let rule_names: FastMap<u32, Vec<u16>> = rule_names
            .into_iter()
            .filter_map(|(identity, name)| Some((engine.native_rule_id(identity)?.0, name)))
            .collect();
        (rule_names, engine.matched_rules(&nodes, false))
    });

    let mut text = Vec::new();
    for (element, rules) in elements.into_iter().zip(matches) {
        if rules.as_ref().is_some_and(Vec::is_empty) {
            continue;
        }
        let element = element.read(&main_thread).as_element().expect("the node is an element");
        push_units(&mut text, element.local_name().units());
        push_id_and_classes(&mut text, element);
        let Some(rules) = rules else {
            text.extend(": the engine could not answer\n".encode_utf16());
            continue;
        };
        text.push(u16::from(b':'));
        for matched in rules {
            text.push(u16::from(b' '));
            match rule_names.get(&matched.rule.0) {
                Some(name) => text.extend(name),
                None => text.extend(format!("<rule {}>", matched.rule.0 + 1).encode_utf16()),
            }
            if let Some(pseudo_element) = matched.pseudo_element {
                text.extend(format!("[pseudo {pseudo_element}]").encode_utf16());
            }
        }
        text.push(u16::from(b'\n'));
    }
    ak::Utf16String::from_utf16(&text)
}

/// What the style of a document holds on the heap.
pub struct StyleMemory {
    /// The name and the bytes of each owner of memory in the style engine.
    pub owners: Vec<(&'static str, usize)>,
    /// The bytes the elements refer to their installed styles in.
    pub installed_styles: usize,
    /// The bytes of the lists and the records of the animations of the elements.
    pub animation_records: usize,
    /// The elements the document holds.
    pub elements: usize,
    /// The elements that hold a style record.
    pub styled_elements: usize,
}

/// What the style of `document` holds on the heap, by owner, but for the objects script sees of its animations.
pub fn style_memory(cx: impl OnMainThread, document: &NodeCell) -> StyleMemory {
    let (main_thread, document) = crate::dom::bindings::main_thread_and_node(cx, document);
    let report = host_of(&main_thread, document).map_or_else(MemoryReport::default, |host| {
        let read = host.begun_read_of_script_call(forced_read());
        engine_calls::memory_report(host, read, HeapSizer::default())
    });

    let mut installed_styles = 0;
    let mut animation_records = 0;
    let mut counted_keyframe_sets = HashSet::new();
    let mut current = document.first_child();
    while let Some(node) = current {
        if node.is_element() {
            installed_styles += size_of::<*const ()>();
        }
        if let Some(animations) = node.element_animations() {
            animation_records += record_memory_size(animations, &mut counted_keyframe_sets);
        }
        current = node.next_in_subtree(document);
    }
    StyleMemory {
        owners: MemoryOwner::ALL
            .iter()
            .map(|&owner| (owner.name(), report.bytes(owner)))
            .collect(),
        installed_styles,
        animation_records,
        elements: report.elements,
        styled_elements: report.styled_elements,
    }
}

/// The bytes that the style engines of `document` and the documents its frames show hold on the heap, counting what
/// they share once.
pub fn style_memory_of_frames(cx: impl OnMainThread, document: &NodeCell) -> usize {
    let (_, document) = crate::dom::bindings::main_thread_and_node(cx, document);
    let mut sizer = HeapSizer::default();
    let mut bytes = 0;
    for navigable in inclusive_descendant_navigables(document) {
        let Some(document) = rooted_navigable(&navigable)
            .as_local()
            .and_then(LocalNavigableRef::active_document)
        else {
            continue;
        };
        bytes += with_host(cx, document.cell(), |host| {
            let read = host.begun_read_of_script_call(forced_read());
            let mut report = engine_calls::memory_report(host, read, std::mem::take(&mut sizer));
            sizer = std::mem::take(&mut report.sizer);
            MemoryOwner::ALL.iter().map(|&owner| report.bytes(owner)).sum::<usize>()
        });
    }
    bytes
}

/// The name and the value of each counter of the style engine of `document`.
pub fn style_engine_counters(cx: impl OnMainThread, document: &NodeCell) -> Vec<(&'static str, u64)> {
    with_host(cx, document, |host| {
        engine_calls::counters(host, host.begun_read_of_script_call(forced_read()))
    })
}

pub fn update_style(cx: impl OnMainThread, document: &NodeCell) {
    let (mut main_thread, document) = crate::dom::bindings::may_run_script_and_node(cx, document);
    style_update::update_style(&mut main_thread, document);
}

pub fn style_update_statistics(cx: impl OnMainThread, document: &NodeCell) -> StyleUpdateStatistics {
    style_update::statistics(crate::dom::bindings::main_thread_and_node(cx, document).1)
}

/// Which facts a dump of style records names beside the records.
#[derive(Clone, Copy, Debug)]
pub struct StyleRecordsDumpFacts {
    pub custom_property_environments: bool,
    pub layout: bool,
    pub groups: bool,
}

/// The style record each element in the tree of `root` holds, one line for each element, numbering the records from one
/// in the order the elements hold them, with `facts` of each. Where the facts are those of layout, layout is brought up
/// to date first.
pub fn dump_style_records(cx: impl OnMainThread, root: &NodeCell, facts: StyleRecordsDumpFacts) -> ak::Utf16String {
    if facts.layout {
        update_layout(cx, root);
    }
    let (main_thread, root) = crate::dom::bindings::main_thread_and_node(cx, root);
    let main_thread = &main_thread;
    let dump = |layout: Option<(&RowIdentities, &RowSnapshot)>| {
        let mut dump = StyleRecordsDump::new(main_thread, layout, facts.custom_property_environments, facts.groups);
        dump.dump(root);
        ak::Utf16String::from_utf16(&dump.into_text())
    };
    match host_of(main_thread, root) {
        Some(host) if facts.layout => {
            let identities = host.row_identities(forced_read());
            host.read_rows_with_snapshot(forced_read(), |rows, _| dump(Some((&identities, rows))))
        }
        _ => dump(None),
    }
}

/// The animations the compositor runs for `document`, one line each in the order of their text, and what is wrong with
/// them.
pub fn dump_compositor_animations(cx: impl OnMainThread, document: &NodeCell) -> ak::Utf16String {
    let lines = of_rendered_document(cx, document, |main_thread, document, host, read| {
        let Some(animations) = read_arena(host, read, (), |arena, ()| compositor_animations(arena)) else {
            return Vec::new();
        };
        let mut lines: Vec<Vec<u16>> = animations
            .animations
            .into_iter()
            .map(|(property, element)| {
                let mut line: Vec<u16> = property.encode_utf16().collect();
                line.push(u16::from(b' '));
                match element.and_then(|element| element_for_style_node(main_thread, document, element.raw())) {
                    Some(element) => line.extend(debug_description(main_thread, element)),
                    None => line.extend("(no element)".encode_utf16()),
                }
                line
            })
            .collect();
        lines.sort_unstable();
        if !lines.is_empty() && !animations.share_timing_anchor {
            lines.push("timing anchors differ".encode_utf16().collect());
        }
        if !animations.target_valid_nodes {
            lines.push("an animation drives no live node".encode_utf16().collect());
        }
        lines
    });
    let mut text = Vec::new();
    for line in lines.unwrap_or_default() {
        text.extend(line);
        text.push(u16::from(b'\n'));
    }
    ak::Utf16String::from_utf16(&text)
}

/// The nodes of the visual context tree that the box of `element` owns, one line each.
pub fn dump_visual_context_nodes(cx: impl OnMainThread, element: &NodeCell) -> String {
    update_layout(cx, element);
    of_rendered_document(cx, element, |main_thread, _, host, read| {
        let element = NodeRef::from_cell(element, main_thread);
        prepare_paint_properties(main_thread, host, read);
        let row = layout_node(main_thread, host, element)?;
        read_arena(host, read, row, |arena, row| dump_box_visual_context_nodes(arena, row))
    })
    .flatten()
    .unwrap_or_else(|| "(no box)".into())
}

/// The stacking contexts of `document`, one line each.
pub fn dump_stacking_context_tree(cx: impl OnMainThread, document: &NodeCell) -> String {
    update_layout(cx, document);
    let dump = of_rendered_document(
        cx,
        document,
        crate::painting::stacking_context::dump::dump_stacking_context_tree,
    );
    match dump {
        None => "No paintable".into(),
        Some(dump) if dump.is_empty() => "No stacking context".into(),
        Some(dump) => dump,
    }
}

/// Where the stacking contexts of `document` differ from what paint preparation recorded.
pub fn stacking_context_structure_verification_report(cx: impl OnMainThread, document: &NodeCell) -> String {
    update_layout(cx, document);
    of_rendered_document(cx, document, |main_thread, _, host, read| {
        prepare_paint_properties(main_thread, host, read);
        read_arena(host, read, (), |arena, ()| {
            verification_report(arena, arena.bound_viewport_row())
        })
    })
    .unwrap_or_default()
}

/// What changed from the dump `previous` to the dump `current`, both JSON Lines dumps of the display list of one
/// document, or a summary of `current` where there is no previous one.
pub fn display_list_dump_changes(previous: Option<&str>, current: &str) -> String {
    crate::painting::display_list::dump_changes::display_list_dump_changes(previous, current)
}

/// The scrolling state of the display list recorded last for `document`, as JSON.
pub fn recorded_async_scrolling_state(cx: impl OnMainThread, document: &NodeCell) -> String {
    let (main_thread, document) = crate::dom::bindings::main_thread_and_node(cx, document);
    host_of(&main_thread, document).map_or_else(
        empty_async_scrolling_state,
        recorded_scrolling::async_scrolling_state_json,
    )
}

/// The scrolling state of no display list, as JSON.
pub fn empty_async_scrolling_state() -> String {
    libcompositing_rust::ffi::recorded_display_list_async_scrolling_state_json(None)
}

/// Where the first step of a wheel gesture at `position` by `delta`, both in CSS pixels, goes through the
/// display list recorded last for `document`, if any, where the listeners of wheel events changed
/// `wheel_event_listener_state_generation` times.
pub fn recorded_display_list_wheel_route(
    cx: impl OnMainThread,
    document: &NodeCell,
    wheel_event_listener_state_generation: u64,
    position: (f64, f64),
    (delta_x, delta_y): (f64, f64),
) -> Option<FirstWheelStepRouteForTesting> {
    let position = device_position(cx, document, position);
    let delta = FloatPoint {
        x: delta_x as f32,
        y: delta_y as f32,
    };
    with_host(cx, document, |host| {
        recorded_scrolling::route_first_wheel_step(host, wheel_event_listener_state_generation, position, delta)
    })
}

/// Whether the display list recorded last for `document` blocks a wheel event at `position` in CSS pixels.
pub fn recorded_display_list_blocks_wheel_event_at(
    cx: impl OnMainThread,
    document: &NodeCell,
    position: (f64, f64),
) -> bool {
    let position = device_position(cx, document, position);
    with_host(cx, document, |host| {
        recorded_scrolling::blocks_wheel_event_at(host, position)
    })
}
