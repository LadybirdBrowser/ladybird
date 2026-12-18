/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The accessibility tree of a document: which nodes it exposes, and what it says of each, as JSON for the inspector
//! and as the node data the platform accessibility bridges consume. C++ keeps the node data, the IPC type, and the
//! caches that keep it from one build to the next, and Rust hands it each node's fields through the callbacks of
//! [`AccessibilityTreeCallbacks`].
//! https://www.w3.org/TR/wai-aria-1.2/#accessibility_tree

use crate::css::css_enums::{font_style_keyword, text_decoration_line, visibility};
use crate::css::css_pixels::CssPixelRect;
use crate::css::serialize::display_to_string;
use crate::css::style_value::StyleValueData;
use crate::dom::cssom_view::{document_and_host, document_element, forced_read, layout_node, principal_box};
use crate::dom::editability::is_editable_or_editing_host;
use crate::dom::element::as_element;
use crate::dom::element_core::{
    INPUT_TYPE_STATE_CHECKBOX, INPUT_TYPE_STATE_EMAIL, INPUT_TYPE_STATE_NUMBER, INPUT_TYPE_STATE_PASSWORD,
    INPUT_TYPE_STATE_RADIO_BUTTON, INPUT_TYPE_STATE_RANGE, INPUT_TYPE_STATE_SEARCH, INPUT_TYPE_STATE_TELEPHONE,
    INPUT_TYPE_STATE_TEXT, INPUT_TYPE_STATE_URL,
};
use crate::dom::hooks::{self, AriaStep, FocusStep, GeometryRead, GeometryReadFacts};
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_directory::unique_id;
use crate::dom::node_ref::NodeRef;
use crate::dom::rooted_nodes::{RootedNodes, with_rooted_nodes};
use crate::dom::slots::{assign_slottables_if_needed, assigned_node, assigned_node_count};
use crate::dom::strings::units_equal_ascii;
use crate::html::accessible_name::{accessible_description, accessible_name};
use crate::html::aria_role::{AriaRole, is_abstract_role, role_name, role_or_default};
use crate::html::form_controls::is_actually_disabled;
use crate::html::input_state::{INPUT_FACT_SELECTION_APPLIES, facts, type_state};
use crate::html::microsyntaxes::{table_cell_column_span, table_cell_row_span};
use crate::html::presentational_hints::{attribute, equals_ignoring_case};
use crate::html::radio_button_group::{is_checked, is_indeterminate};
use crate::html::text_control::{relevant_value, relevant_value_length, text_control_core, text_node};
use crate::html::{gauges, hyperlink, input, input_shadow_tree, option, table, text_area};
use crate::layout::inline_content::InlineContent;
use crate::layout::node_data::NodeSlotId;
use crate::layout::query::inline_cursor::{CaretPosition, InlineCursor};
use crate::layout::script_entries::{
    TextRange, text_character_x_positions, text_geometry_sources, text_range_rects, text_visual_lines,
};
use crate::layout::text_chunker::GraphemeSegmenter;
use crate::painting::client_rects::{bounding_client_rect, can_compute_client_rects_without_visual_context_update};
use crate::painting::paint_read::PaintRead;
use crate::painting::paintable_data::SELECTION_STATE_FULL;
use crate::painting::viewport_mapping::{ResolvedViewportMapping, ViewportSpace, resolved_viewport_mapping};
use crate::render_state::DocumentHost;
use crate::selection::core::get_selection;
use crate::stage::MainThread;
use ak::Utf16StringUnits;
use core::ffi::c_void;
use core::ops::ControlFlow;
use std::collections::HashMap;
use std::sync::Arc;

crate::stage::main_thread_ffi_entries!(without_host);

/// The fields of the details of the node data that C++ fills in, see WebView::AccessibilityNodeDetails. Each string is
/// the raw word of a reference to a string that passes to C++, or 0 for none.
#[repr(C)]
pub struct AccessibilityDetailsFields<'a> {
    pub value: usize,
    pub url: usize,
    pub language: usize,
    pub live: usize,
    pub keybinding: usize,
    pub table_summary: usize,
    pub column_span: i32,
    pub row_span: i32,
    pub cell_column_index: i32,
    pub table_row_index: i32,
    pub table_row_count: i32,
    pub table_column_count: i32,
    pub table_caption_id: i64,
    pub column_header_ids: ak::Span<'a, i64>,
    pub row_header_ids: ak::Span<'a, i64>,
    pub has_value_numeric: bool,
    pub value_numeric: f64,
    pub has_value_minimum: bool,
    pub value_minimum: f64,
    pub has_value_maximum: bool,
    pub value_maximum: f64,
    pub has_value_step: bool,
    pub value_step: f64,
}

/// The fields of the node data of an element that C++ fills in, see WebView::AccessibilityNodeData. `has_details` says
/// whether the node has details, which `details` then holds; its strings pass to C++ either way.
#[repr(C)]
pub struct AccessibilityFields<'a> {
    pub role: usize,
    pub display: usize,
    pub heading_level: i32,
    pub hierarchical_level: i32,
    pub checked_state: u8,
    pub expanded_state: u8,
    pub pressed_state: u8,
    pub is_disabled: bool,
    pub is_selected: bool,
    pub is_editable: bool,
    pub is_multi_line: bool,
    pub is_password: bool,
    pub is_read_only: bool,
    pub is_required: bool,
    pub is_invalid: bool,
    pub is_multi_selectable: bool,
    pub has_details: bool,
    pub details: AccessibilityDetailsFields<'a>,
}

/// The text style of a text leaf, see WebView::AccessibilityTextStyle. `font` is the Gfx::Font whose family the leaf
/// has, or null, and each string passes to C++.
#[repr(C)]
pub struct AccessibilityTextStyleFields {
    pub font: *const c_void,
    pub font_size: usize,
    pub font_weight: usize,
    pub font_style: usize,
    pub color: usize,
    pub background_color: usize,
    pub text_decoration: usize,
}

/// The geometry of a text leaf or control, see WebView::AccessibilityTextGeometry. `character_offsets` holds an x and
/// a y for each character.
#[repr(C)]
pub struct AccessibilityTextGeometryFields<'a> {
    pub character_offsets: ak::Span<'a, i32>,
    pub line_break_character_offsets: ak::Span<'a, i32>,
    pub line_tops: ak::Span<'a, i32>,
    pub line_heights: ak::Span<'a, i32>,
    pub line_end_x: ak::Span<'a, i32>,
}

/// The line content of a containing block of a text node, the Layout::RustFFI::InlineContent, and the raw
/// document-absolute position of that block, see DOM::Document::CachedTextGeometry::Source.
#[repr(C)]
pub struct TextGeometrySource {
    pub line_content: *const c_void,
    pub x: i32,
    pub y: i32,
}

/// The fields of the node data that are computed on every build, and what tells this build of the node from the last
/// one, see AccessibilityChangeTracker::note().
#[repr(C)]
pub struct AccessibilityNodeEnd<'a> {
    pub parent_id: i64,
    pub bounds_x: i32,
    pub bounds_y: i32,
    pub bounds_width: i32,
    pub bounds_height: i32,
    pub is_focused: bool,
    pub caret_offset: i32,
    pub selection_start: i32,
    pub selection_end: i32,
    pub has_text_control_range: bool,
    pub text_control_start_utf16: u32,
    pub text_control_end_utf16: u32,
    pub text_control_origin_x: i32,
    pub text_control_origin_y: i32,
    pub child_ids: ak::Span<'a, i64>,
    pub record_version: u64,
    pub has_geometry_version: bool,
    pub geometry_version: u64,
}

/// What C++ does for a build of the accessibility tree of a document. Each callback that takes a `sink` fills in the
/// node data that the sink holds, or reads the caches of its document.
#[repr(C)]
pub struct AccessibilityTreeCallbacks {
    /// Updates the layout of the document where it is known to be stale, and answers whether it did.
    pub update_layout_if_known_stale: unsafe extern "C" fn(document: &NodeCell) -> bool,
    /// Begins the data of `node`, restored from the record that its document keeps of it where `restore` says so, and
    /// answers the version of that record, or 0 where it restored none, and whether the restored data is a password
    /// field's.
    pub begin_node:
        unsafe extern "C" fn(sink: *mut c_void, node: &NodeCell, restore: bool, is_password: &mut bool) -> u64,
    /// Sets the name and description of the element `element` to the ones its document keeps for it, and answers
    /// whether it keeps them.
    pub use_kept_text: unsafe extern "C" fn(sink: *mut c_void, element: &NodeCell) -> bool,
    /// Sets the name and description of the node, which the document keeps for `element` where it is given.
    pub set_text: unsafe extern "C" fn(sink: *mut c_void, element: Option<&NodeCell>, name: usize, description: usize),
    pub set_fields: unsafe extern "C" fn(sink: *mut c_void, fields: &AccessibilityFields<'_>),
    pub set_text_style: unsafe extern "C" fn(sink: *mut c_void, style: &AccessibilityTextStyleFields),
    pub set_text_geometry: unsafe extern "C" fn(sink: *mut c_void, geometry: &AccessibilityTextGeometryFields<'_>),
    /// Sets the character geometry of the text node `text` to the one its document keeps for it, where that came from
    /// the same `sources`, and answers its version, or 0.
    pub reuse_text_geometry: unsafe extern "C" fn(
        sink: *mut c_void,
        text: &NodeCell,
        sources: *const TextGeometrySource,
        count: usize,
    ) -> u64,
    /// Keeps the character geometry of the node for the text node `text` with the record of it, along with the
    /// references to line content that `sources` pass, and answers its version, or 0 where it keeps none.
    pub keep_text_geometry: unsafe extern "C" fn(
        sink: *mut c_void,
        text: &NodeCell,
        sources: *const TextGeometrySource,
        count: usize,
    ) -> u64,
    /// Keeps the data of the node as the record of `node`, and answers the version of the record, or 0.
    pub keep_record: unsafe extern "C" fn(sink: *mut c_void, node: &NodeCell) -> u64,
    /// Ends the data of the node, and hands it on.
    pub end_node: unsafe extern "C" fn(sink: *mut c_void, end: &AccessibilityNodeEnd<'_>),
}

const NO_NODE: u32 = u32::MAX;

/// An integer rect, as Gfx::IntRect has it.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct IntRect {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

impl IntRect {
    fn of(rect: CssPixelRect) -> Self {
        Self {
            x: rect.x.to_int(),
            y: rect.y.to_int(),
            width: rect.width.to_int(),
            height: rect.height.to_int(),
        }
    }

    fn is_empty(self) -> bool {
        self.width <= 0 || self.height <= 0
    }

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

/// The nodes of the accessibility tree that a build makes, rooted, and the children of each, by index.
struct TreeShape {
    first_child: Vec<u32>,
    last_child: Vec<u32>,
    next_sibling: Vec<u32>,
}

impl TreeShape {
    fn append(&mut self, nodes: &mut RootedNodes<'_>, node: NodeRef, parent: u32) -> u32 {
        let index = nodes.len() as u32;
        nodes.push(node);
        self.first_child.push(NO_NODE);
        self.last_child.push(NO_NODE);
        self.next_sibling.push(NO_NODE);
        if parent != NO_NODE {
            let parent = parent as usize;
            if self.last_child[parent] == NO_NODE {
                self.first_child[parent] = index;
            } else {
                self.next_sibling[self.last_child[parent] as usize] = index;
            }
            self.last_child[parent] = index;
        }
        index
    }

    fn children(&self, index: u32) -> impl Iterator<Item = u32> + '_ {
        let mut child = self.first_child[index as usize];
        core::iter::from_fn(move || {
            if child == NO_NODE {
                return None;
            }
            let current = child;
            child = self.next_sibling[current as usize];
            Some(current)
        })
    }
}

/// The slots that the cells of an HTML table cover, and the index of each row in the table's rows collection. This
/// counts every cell and row of the DOM, including the ones the accessibility tree leaves out, so the bridges can place
/// the cells they see. Rows and cells are named by their unique IDs.
/// https://html.spec.whatwg.org/multipage/tables.html#forming-a-table
#[derive(Default)]
struct TableModel {
    row_indices: HashMap<i64, i32>,
    /// The column of each cell, and the number of rows it spans.
    cell_slots: HashMap<i64, (i32, i32)>,
    column_count: i32,
}

/// One build of the accessibility tree of a document.
struct Build<'a, 'b> {
    main_thread: &'a mut MainThread<'b>,
    document: NodeRef,
    context: *const c_void,
    callbacks: &'a AccessibilityTreeCallbacks,
    /// The facts of the document as of its latest layout, once read.
    facts: Option<GeometryReadFacts>,
    /// The mapping of the viewport of the document as of its latest layout, once made.
    viewport_mapping: Option<ResolvedViewportMapping>,
    /// OPTIMIZATION: Every cell and row of a table asks for the model of the table, and the rows of a table can hold
    ///               tables of their own, so the build keeps the model of each table it made, by the table's unique ID.
    table_models: HashMap<i64, TableModel>,
}

fn attribute_value(main_thread: &MainThread<'_>, element: NodeRef, name: usize) -> Option<ak::Utf16String> {
    attribute(as_element(main_thread, element), name).map(|value| value.to_utf16_string())
}

fn has_attribute(main_thread: &MainThread<'_>, element: NodeRef, name: usize) -> bool {
    attribute(as_element(main_thread, element), name).is_some()
}

/// Whether `element` has the attribute `name`, and its value is `value`.
fn attribute_is(main_thread: &MainThread<'_>, element: NodeRef, name: usize, value: &str) -> bool {
    attribute(as_element(main_thread, element), name)
        .is_some_and(|attribute| units_equal_ascii(attribute.units(), value))
}

fn units_to_vec(units: Utf16StringUnits<'_>) -> Vec<u16> {
    (0..units.len()).map(|index| units.code_unit_at(index)).collect()
}

/// Each code point of `text`, and the number of code units it takes, as AK::Utf16View walks them: a surrogate that is
/// not part of a pair is a code point of its own.
fn code_points(text: &[u16]) -> impl Iterator<Item = (u32, usize)> + '_ {
    let mut index = 0;
    core::iter::from_fn(move || {
        let unit = *text.get(index)?;
        if (0xD800..0xDC00).contains(&unit)
            && let Some(&next) = text.get(index + 1)
            && (0xDC00..0xE000).contains(&next)
        {
            index += 2;
            return Some((
                0x10000 + ((u32::from(unit) - 0xD800) << 10) + (u32::from(next) - 0xDC00),
                2,
            ));
        }
        index += 1;
        Some((u32::from(unit), 1))
    })
}

/// The number of code points of `text` that end at or before `offset`, as AK::Utf16View::code_point_offset_of() counts
/// them.
fn code_point_offset_of(text: &[u16], offset: usize) -> usize {
    let mut end = 0;
    code_points(text)
        .take_while(|&(_, length)| {
            end += length;
            end <= offset
        })
        .count()
}

/// Whether `text` is ASCII whitespace as AK has it, which includes U+000B, or empty.
fn is_ascii_whitespace(units: Utf16StringUnits<'_>) -> bool {
    (0..units.len()).all(|index| matches!(units.code_unit_at(index), 0x09..=0x0D | 0x20))
}

/// `text` without the ASCII whitespace at its ends.
/// https://infra.spec.whatwg.org/#strip-leading-and-trailing-ascii-whitespace
fn strip_ascii_whitespace(text: &[u16]) -> &[u16] {
    let is_whitespace = |unit: &u16| matches!(unit, 0x09 | 0x0A | 0x0C | 0x0D | 0x20);
    let start = text.iter().position(|unit| !is_whitespace(unit)).unwrap_or(text.len());
    let end = text
        .iter()
        .rposition(|unit| !is_whitespace(unit))
        .map_or(start, |end| end + 1);
    &text[start..end]
}

/// The number that `value` is, as AK's to_number() parses it: the whole value but its ASCII whitespace, and no infinity
/// or NaN.
fn parse_number<T: core::str::FromStr>(value: Utf16StringUnits<'_>) -> Option<T> {
    let mut text = String::with_capacity(value.len());
    for index in 0..value.len() {
        let unit = value.code_unit_at(index);
        text.push(char::from(u8::try_from(unit).ok().filter(u8::is_ascii)?));
    }
    let text = text.trim_matches(|character| matches!(character, ' ' | '\t' | '\n' | '\x0B' | '\x0C' | '\r'));
    if text
        .bytes()
        .any(|byte| byte.is_ascii_alphabetic() && byte != b'e' && byte != b'E')
    {
        return None;
    }
    text.parse().ok()
}

fn to_flat_string(text: &str) -> ak::Utf16String {
    ak::Utf16String::from_utf8(text)
}

fn raw_string_or_none(text: Option<ak::Utf16String>) -> usize {
    text.map_or(0, ak::Utf16String::into_raw)
}

/// The color as Gfx::Color::to_string_without_alpha() writes it.
fn color_without_alpha(color: u32) -> String {
    format!(
        "#{:02x}{:02x}{:02x}",
        (color >> 16) & 0xFF,
        (color >> 8) & 0xFF,
        color & 0xFF
    )
}

fn is_frame_element(element: NodeRef) -> bool {
    matches!(
        element.class_id(),
        NodeClassId::HTMLIFrameElement | NodeClassId::HTMLFrameElement
    )
}

fn parent_element(node: NodeRef) -> Option<NodeRef> {
    node.parent().filter(|parent| parent.is_element())
}

fn is_text(node: NodeRef) -> bool {
    node.class_id().is_a(NodeClassId::Text)
}

/// The table whose rows collection holds `row`, a row.
fn table_of_row(row: NodeRef) -> Option<NodeRef> {
    let parent = row.parent()?;
    if parent.class_id() == NodeClassId::HTMLTableElement {
        return Some(parent);
    }
    if parent.class_id() == NodeClassId::HTMLTableSectionElement {
        return parent
            .parent()
            .filter(|table| table.class_id() == NodeClassId::HTMLTableElement);
    }
    None
}

fn column_span(main_thread: &MainThread<'_>, cell: NodeRef) -> i32 {
    table_cell_column_span(
        attribute(as_element(main_thread, cell), ak::fly_string_raw!("colspan")).map(|value| value.units()),
    ) as i32
}

fn row_span(main_thread: &MainThread<'_>, cell: NodeRef) -> i32 {
    table_cell_row_span(
        attribute(as_element(main_thread, cell), ak::fly_string_raw!("rowspan")).map(|value| value.units()),
    ) as i32
}

/// The offset in the mask of the password `password` that is at `offset` in the password. The mask has one mark for
/// each grapheme cluster, see text_transform.rs, and an offset inside of a cluster is at the start of its mark, which
/// is where the caret is painted.
fn password_mask_offset(password: &[u16], offset: usize) -> usize {
    let segmenter = GraphemeSegmenter::new(password);
    let mut mask_offset = 0;
    let mut boundary = 0;
    while let Some(next) = segmenter.next_boundary(boundary, false) {
        if next > offset {
            break;
        }
        mask_offset += 1;
        boundary = next;
    }
    mask_offset
}

/// The advance of one code point shaped on its own, which is what a per-character offset table wants, kerning and
/// ligatures across the character boundary aside.
fn glyph_advance(font: &libgfx_rust::font::FontHandle, code_point: u32) -> f32 {
    let mut units = [0u16; 2];
    let text = match char::from_u32(code_point) {
        Some(character) => &*character.encode_utf16(&mut units),
        None => {
            units[0] = code_point as u16;
            &units[..1]
        }
    };
    font.measure_text_width(text)
}

fn push_ascii(out: &mut Vec<u16>, text: &str) {
    out.extend(text.bytes().map(u16::from));
}

/// Writes `text` as a JSON string, escaped as AK's JSON serializer escapes it.
fn push_json_string(out: &mut Vec<u16>, text: impl Iterator<Item = u16>) {
    out.push(u16::from(b'"'));
    for unit in text {
        match unit {
            0x08 => push_ascii(out, "\\b"),
            0x0A => push_ascii(out, "\\n"),
            0x09 => push_ascii(out, "\\t"),
            0x22 => push_ascii(out, "\\\""),
            0x5C => push_ascii(out, "\\\\"),
            0x00..=0x1F => push_ascii(out, &format!("\\u{unit:04x}")),
            _ => out.push(unit),
        }
    }
    out.push(u16::from(b'"'));
}

fn units_iter(units: Utf16StringUnits<'_>) -> impl Iterator<Item = u16> + '_ {
    (0..units.len()).map(move |index| units.code_unit_at(index))
}

/// The geometry of the characters and lines of a text leaf or control.
#[derive(Default)]
struct TextGeometry {
    character_offsets: Vec<i32>,
    line_break_character_offsets: Vec<i32>,
    line_tops: Vec<i32>,
    line_heights: Vec<i32>,
    line_end_x: Vec<i32>,
}

enum TextGeometryTarget<'a> {
    Leaf(&'a mut IntRect),
    Control(CssPixelRect),
}

impl<'a, 'b> Build<'a, 'b> {
    fn new(
        main_thread: &'a mut MainThread<'b>,
        document: NodeRef,
        context: *const c_void,
        callbacks: &'a AccessibilityTreeCallbacks,
    ) -> Self {
        Self {
            main_thread,
            document,
            context,
            callbacks,
            facts: None,
            viewport_mapping: None,
            table_models: HashMap::new(),
        }
    }

    /// NB: What a build computes for the nodes before this one, such as roles and accessible names, can leave layout
    ///     out of date, and the checks of the next node read it. Only layout known to be stale is updated, as asking
    ///     per node must stay cheap on a large tree.
    fn update_layout_if_known_stale(&mut self) {
        // SAFETY: The document is live.
        if unsafe { (self.callbacks.update_layout_if_known_stale)(self.document.cell()) } {
            self.facts = None;
            self.viewport_mapping = None;
        }
    }

    fn facts(&mut self) -> GeometryReadFacts {
        if let Some(facts) = self.facts {
            return facts;
        }
        let facts = hooks::prepare_geometry_read(self.main_thread, self.document, GeometryRead::DocumentState);
        self.facts = Some(facts);
        facts
    }

    fn host(&self) -> Option<&'static DocumentHost> {
        document_and_host(self.main_thread, self.document)
    }

    fn ensure_viewport_mapping(&mut self) {
        if self.viewport_mapping.is_some() {
            return;
        }
        let facts = self.facts();
        let mapping = match self.host() {
            Some(host) if facts.is_rendered => {
                let read = host.begun_read_of_script_call(forced_read());
                resolved_viewport_mapping(self.main_thread, host, read, facts.device_pixels_per_css_pixel as f32)
            }
            _ => ResolvedViewportMapping::unmapped(),
        };
        self.viewport_mapping = Some(mapping);
    }

    fn row_of(&self, node: NodeRef) -> Option<(&'static DocumentHost, NodeSlotId)> {
        let host = self.host()?;
        Some((host, layout_node(self.main_thread, host, node)?))
    }

    fn has_layout_node(&self, node: NodeRef) -> bool {
        self.row_of(node).is_some()
    }

    fn has_display_contents(&self, element: NodeRef) -> bool {
        as_element(self.main_thread, element)
            .installed_style()
            .is_some_and(|style| style.computed_values().display().is_contents())
    }

    fn is_visibility_hidden(&self, element: NodeRef) -> bool {
        as_element(self.main_thread, element)
            .installed_style()
            .is_some_and(|style| style.computed_values().visibility() != visibility::VISIBLE)
    }

    fn is_focused(&self, element: NodeRef) -> bool {
        element.document().document_core().focused_area() == Some(element)
    }

    /// Whether `node` is a text node of ASCII whitespace that renders nothing of interest: none at all, or only inside
    /// an anonymous box.
    fn is_uninteresting_whitespace_node(&self, node: NodeRef) -> bool {
        if !is_text(node) || !is_ascii_whitespace(node.read(self.main_thread).data().units()) {
            return false;
        }
        let Some((host, row)) = self.row_of(node) else {
            return true;
        };
        host.row_identities(forced_read()).parent_is_anonymous(row)
    }

    /// Whether aria-hidden="true" is on `element` or an ancestor of it. A descendant's aria-hidden="false" doesn't
    /// override it, so the walk keeps going up past values other than "true", rather than stopping at the first
    /// aria-hidden attribute.
    fn is_aria_hidden(&self, element: NodeRef) -> bool {
        let mut node = Some(element);
        while let Some(current) = node {
            if attribute_is(self.main_thread, current, ak::fly_string_raw!("aria-hidden"), "true") {
                return true;
            }
            node = parent_element(current);
        }
        false
    }

    /// https://www.w3.org/TR/wai-aria-1.2/#tree_exclusion
    fn exclude_from_accessibility_tree(&mut self, element: NodeRef, role: Option<AriaRole>) -> bool {
        // The following elements are not exposed via the accessibility API and user agents MUST NOT include them in the accessibility tree:

        // Elements, including their descendent elements, that have host language semantics specifying that the element is not displayed, such as CSS display:none, visibility:hidden, or the HTML hidden attribute.
        // NB: A display:contents element has no layout node either, but it is displayed: its children are laid out in
        //     its parent's box. So the missing layout box alone doesn't exclude it. Blink
        //     (AXObject::ShouldIgnoreForHiddenOrInert, HasDisplayContentsStyle), Gecko
        //     (nsCoreUtils::CanCreateAccessibleWithoutFrame, IsDisplayContents) and WebKit (AXObjectCache::getOrCreate,
        //     hasDisplayContents) all keep such an element.
        if !element.read(self.main_thread).core().has_layout_box() && !self.has_display_contents(element) {
            return true;
        }

        // visibility:hidden
        if self.is_visibility_hidden(element) {
            return true;
        }

        // Elements with none or presentation as the first role in the role attribute. However, their exclusion is conditional. In addition, the element's descendants and text content are generally included. These exceptions and conditions are documented in the presentation (role) section.
        // NB: role_or_default() has already applied the presentational-role conflict rules: a none/presentation role
        //     attribute on an element that's focusable or carries a global ARIA attribute came back as the implicit
        //     role. So a none here is an implicit one: an img with an empty alt and no ARIA name. It stays out
        //     whatever other ARIA attributes it carries, as in WebKit (AccessibilityRenderObject::computeIsIgnored());
        //     Blink (AXNodeObject::ShouldIncludeBasedOnSemantics()) and Gecko
        //     (nsAccessibilityService::ShouldCreateImgAccessible()) keep such an img for any ARIA attribute.
        if matches!(role, Some(AriaRole::none | AriaRole::presentation)) {
            return true;
        }

        // If not already excluded from the accessibility tree per the above rules, user agents SHOULD NOT include the following elements in the accessibility tree:
        //    Elements, including their descendants, that have aria-hidden set to true. In other words, aria-hidden="true" on a parent overrides aria-hidden="false" on descendants.
        if self.is_aria_hidden(element) {
            return true;
        }
        //    Any descendants of elements that have the characteristic "Children Presentational: True" unless the descendant is not allowed to be presentational because it meets one of the conditions for exception described in Presentational Roles Conflict Resolution. However, the text content of any excluded descendants is included.
        //    Elements with the following roles have the characteristic "Children Presentational: True":
        //      button
        //      checkbox
        //      img
        //      menuitemcheckbox
        //      menuitemradio
        //      meter
        //      option
        //      progressbar
        //      radio
        //      scrollbar
        //      separator
        //      slider
        //      switch
        //      tab
        false
    }

    /// https://www.w3.org/TR/wai-aria-1.2/#tree_inclusion
    fn include_in_accessibility_tree(&mut self, element: NodeRef) -> bool {
        let role = role_or_default(self.main_thread, element);
        // If not excluded from or marked as hidden in the accessibility tree per the rules above in Excluding Elements in the Accessibility Tree, user agents MUST provide an accessible object in the accessibility tree for DOM elements that meet any of the following criteria:
        if self.exclude_from_accessibility_tree(element, role) {
            return false;
        }
        // Elements that are not hidden and may fire an accessibility API event, including:
        // Elements that are currently focused, even if the element or one of its ancestor elements has its aria-hidden attribute set to true.
        if self.is_focused(element) {
            return true;
        }
        // TODO: Elements that are a valid target of an aria-activedescendant attribute.

        // Elements that have an explicit role or a global WAI-ARIA attribute and do not have aria-hidden set to true. (See Excluding Elements in the Accessibility Tree for additional guidance on aria-hidden.)
        // NOTE: The spec says only explicit roles count, but playing around in other browsers, this does not seem to be true in practice (for example button elements are always exposed with their implicit role if none is set)
        //       This issue https://github.com/w3c/aria/issues/1851 seeks clarification on this point
        let not_aria_hidden = !attribute_is(self.main_thread, element, ak::fly_string_raw!("aria-hidden"), "true");
        if (role.is_some() || hooks::aria_step(self.main_thread, element, AriaStep::HasGlobalAriaAttribute) != 0)
            && not_aria_hidden
        {
            return true;
        }

        // NB: A navigable container that holds a document (an iframe, e.g.) is a tree node in its own right, as Gecko
        //     (nsAccessibilityService::CreateAccessible makes an OuterDocAccessible of an outer-doc frame), WebKit
        //     (AccessibilityRenderObject::isWidget() for a RenderWidget) and Blink
        //     (AXNodeObject::NativeRoleIgnoringAria() gives a frame Role::kIframe) expose it: the node the child
        //     document hangs off once the tree descends into iframes, and until then, the one that carries the focus
        //     when it moves into the iframe. An object or embed element showing anything but a document stays out.
        if element.class_id().is_a(NodeClassId::NavigableContainer)
            && hooks::focus_step(self.main_thread, element, FocusStep::ContentNavigableActiveDocument).0
        {
            return true;
        }

        // NB: A password input has no role (HTML-AAM maps input type=password to none, so its default role leaves it
        //     roleless), but every engine exposes it as a text field: Gecko (HTMLTextFieldAccessible::NativeRole()
        //     gives it roles::PASSWORD_TEXT), WebKit (AccessibilityNodeObject::isSecureField() marks its text field)
        //     and Blink (AXNodeObject::NativeRoleIgnoringAria() gives an input element kTextField by default). So,
        //     include one even when nothing names it: the platform bridges map it to their password-field roles.
        if element.class_id() == NodeClassId::HTMLInputElement
            && type_state(element) == INPUT_TYPE_STATE_PASSWORD
            && not_aria_hidden
        {
            return true;
        }

        // TODO: Elements that are not hidden and have an ID that is referenced by another element via a WAI-ARIA property.

        false
    }

    /// Pushes to `stack` the children an accessibility subtree is built from, those of the flat tree, last first, each
    /// with `parent` in `parents`: A shadow host's come from its shadow root, and a slot's are its assigned nodes when
    /// it has any. A user agent shadow root stays out, since its host is exposed as the one control it draws.
    fn push_flat_tree_children(
        &mut self,
        node: NodeRef,
        stack: &mut RootedNodes<'_>,
        parents: &mut Vec<u32>,
        parent: u32,
        elements_only: bool,
    ) {
        let start = stack.len();
        let mut children_from = node;
        let mut assigned_nodes = 0;
        if node.is_element() {
            if let Some(shadow_root) = node.shadow_root()
                && !shadow_root.is_user_agent_internal_shadow_root()
            {
                children_from = shadow_root;
            } else if node.class_id() == NodeClassId::HTMLSlotElement {
                let root = node.root();
                if root.is_shadow_root() {
                    assign_slottables_if_needed(self.main_thread, root);
                }
                assigned_nodes = assigned_node_count(node);
            }
        }
        if assigned_nodes > 0 {
            for index in 0..assigned_nodes {
                let child = assigned_node(node, index);
                if !elements_only || child.is_element() {
                    stack.push(child);
                }
            }
        } else {
            for child in children_from.children() {
                if !elements_only || child.is_element() {
                    stack.push(child);
                }
            }
        }
        let end = stack.len();
        parents.resize(end, parent);
        stack_reverse(stack, start, end);
    }

    /// Builds the accessibility tree of the document into `nodes`, with the document element at index 0 where the
    /// tree has one. `stack` holds the nodes still to visit.
    fn build_tree(&mut self, nodes: &mut RootedNodes<'_>, stack: &mut RootedNodes<'_>) -> TreeShape {
        let mut shape = TreeShape {
            first_child: Vec::new(),
            last_child: Vec::new(),
            next_sibling: Vec::new(),
        };
        self.update_layout_if_known_stale();
        let Some(root) = document_element(self.document) else {
            return shape;
        };
        if !self.include_in_accessibility_tree(root) {
            return shape;
        }
        let root_index = shape.append(nodes, root, NO_NODE);
        // NB: A page's DOM can be many thousands of levels deep, so the walk keeps a stack of its own rather than
        //     recursing, as a frame per level would exhaust the thread's stack.
        let mut parents = Vec::new();
        self.push_flat_tree_children(root, stack, &mut parents, root_index, false);
        while let Some(parent) = parents.pop() {
            let node = stack.last();
            stack.truncate(stack.len() - 1);
            self.build_node(node, parent, nodes, &mut shape, stack, &mut parents);
        }
        shape
    }

    fn build_node(
        &mut self,
        node: NodeRef,
        parent: u32,
        nodes: &mut RootedNodes<'_>,
        shape: &mut TreeShape,
        stack: &mut RootedNodes<'_>,
        parents: &mut Vec<u32>,
    ) {
        self.update_layout_if_known_stale();

        if self.is_uninteresting_whitespace_node(node) {
            return;
        }

        if node.is_element() {
            if matches!(
                node.class_id(),
                NodeClassId::HTMLScriptElement | NodeClassId::HTMLStyleElement
            ) {
                return;
            }

            if self.include_in_accessibility_tree(node) {
                let index = shape.append(nodes, node, parent);

                // NB: HTMLSelectElement renders its options inside a shadow-DOM popup; the option elements themselves
                //     have no layout node when the popup is closed, so the usual exclusion check (which bails for
                //     elements without a layout node) would skip them. Therefore, the select's children are visited
                //     directly here, applying only the exclusions that don't depend on layout. And the children are
                //     walked rather than the list of options, which would flatten the options and lose the grouping an
                //     optgroup carries.
                if node.class_id() == NodeClassId::HTMLSelectElement {
                    let is_excluded = |build: &Self, child: NodeRef| {
                        build.is_aria_hidden(child)
                            || has_attribute(build.main_thread, child, ak::fly_string_raw!("hidden"))
                    };
                    for child in node.children() {
                        if child.class_id() == NodeClassId::HTMLOptionElement {
                            if !is_excluded(self, child) {
                                shape.append(nodes, child, index);
                            }
                        } else if child.class_id() == NodeClassId::HTMLOptGroupElement {
                            if is_excluded(self, child) {
                                continue;
                            }
                            let group_index = shape.append(nodes, child, index);
                            for group_child in child.children() {
                                if group_child.class_id() == NodeClassId::HTMLOptionElement
                                    && !is_excluded(self, group_child)
                                {
                                    shape.append(nodes, group_child, group_index);
                                }
                            }
                        }
                    }
                } else {
                    self.push_flat_tree_children(node, stack, parents, index, false);
                }
                return;
            }

            self.update_layout_if_known_stale();

            // NB: A display:contents element has no box of its own, but its children can still render.
            // https://www.w3.org/TR/wai-aria-1.2/#tree_exclusion
            // The following elements are not exposed via the accessibility API and user agents MUST NOT include them in the accessibility tree: Elements, including their descendent elements, that have host language semantics specifying that the element is not displayed, such as CSS display:none, visibility:hidden, or the HTML hidden attribute.
            if (!self.has_layout_node(node) && !self.has_display_contents(node)) || self.is_aria_hidden(node) {
                return;
            }

            // NB: An excluded element's children are flattened into its parent, each under its own checks.
            // AD-HOC: The tree-exclusion text above lists visibility:hidden with display:none, descendants included.
            //         But visibility is inherited, and a descendant that sets it back to visible renders, so a
            //         visibility:hidden element is excluded on its own account (exclude_from_accessibility_tree())
            //         while each element child gets its own check here; only its text children, which can't override
            //         it, stay out. Gecko (nsAccessibilityService::CreateAccessible creates no accessible for an
            //         invisible frame but doesn't mark the subtree hidden), WebKit
            //         (AccessibilityObject::defaultObjectInclusion ignores the hidden object, and its ancestor walk
            //         checks display:none only, since visibility:visible cancels out visibility:hidden) and Blink
            //         (AXObject::ComputeIsHiddenViaStyle judges each object by its own style, with static text taking
            //         its parent's answer) all expose such a descendant.
            let is_visibility_hidden = self.is_visibility_hidden(node);
            self.push_flat_tree_children(node, stack, parents, parent, is_visibility_hidden);
            return;
        }

        if is_text(node) {
            // NB: Whitespace that renders nothing (a line's leading or trailing whitespace, the indentation between
            //     block children, e.g.) has nothing to expose, so it stays out, as in Gecko
            //     (nsAccessibilityService::CreateAccessible creates no accessible for a text frame with no rendered
            //     text), Blink (IsLayoutTextRelevantForAccessibility drops collapsible whitespace that separates
            //     nothing) and WebKit (AccessibilityRenderObject::computeIsIgnored ignores a RenderText without
            //     rendered text, and every whitespace-only one besides). Whitespace that does render, the space
            //     between two inline siblings, stays: Gecko and Blink expose it, and it's what keeps the siblings'
            //     text apart in an AT's text view.
            if is_ascii_whitespace(node.read(self.main_thread).data().units()) {
                let has_rendered_text = self
                    .row_of(node)
                    .is_some_and(|(host, row)| crate::painting::ffi::render_state_text_has_rendered_text(host, row));
                if !has_rendered_text {
                    return;
                }
            }
            shape.append(nodes, node, parent);
        }
    }
}

/// Reverses the nodes of `stack` from `start` up to `end`.
fn stack_reverse(stack: &mut RootedNodes<'_>, start: usize, end: usize) {
    let (mut low, mut high) = (start, end);
    while low + 1 < high {
        high -= 1;
        stack.swap(low, high);
        low += 1;
    }
}

/// What a text node of the tree renders on, and what its character geometry is computed from.
struct TextRow {
    host: &'static DocumentHost,
    slot: NodeSlotId,
}

/// The line content that the character geometry of a text node is computed from, see [`text_geometry_sources`].
struct GeometrySources(Vec<(Arc<InlineContent>, i32, i32)>);

impl GeometrySources {
    fn borrowed(&self) -> Vec<TextGeometrySource> {
        self.0
            .iter()
            .map(|(content, x, y)| TextGeometrySource {
                line_content: Arc::as_ptr(content).cast(),
                x: *x,
                y: *y,
            })
            .collect()
    }

    /// The sources, with the references to their line content passing to the caller.
    fn into_owned(self) -> Vec<TextGeometrySource> {
        self.0
            .into_iter()
            .map(|(content, x, y)| TextGeometrySource {
                line_content: Arc::into_raw(content).cast(),
                x,
                y,
            })
            .collect()
    }
}

impl Build<'_, '_> {
    /// The rect that getBoundingClientRect() answers for `element`, read from the layout as it is.
    fn bounding_client_rect(&mut self, element: NodeRef) -> CssPixelRect {
        if !self.facts().has_navigable {
            return CssPixelRect::default();
        }
        self.ensure_viewport_mapping();
        let Some((host, slot)) = self.row_of(element) else {
            return CssPixelRect::default();
        };
        let Some(viewport_mapping) = self.viewport_mapping.as_ref() else {
            return CssPixelRect::default();
        };
        host.read_rows(forced_read(), false, |rows| {
            bounding_client_rect(rows, principal_box(rows, slot), &viewport_mapping.mapping())
        })
    }

    /// The viewport-relative box a node reports. A display:contents element has no layout node, so
    /// getBoundingClientRect() gives it an empty rect while its children are laid out in its parent's box; the union of
    /// its child elements' boxes stands in, the way Blink (AXNodeObject::GetRelativeBounds) and Gecko
    /// (LocalAccessible::BoundsInAppUnits) build it. Text directly inside such an element contributes no box of its
    /// own, so whenever the union would miss content, the nearest laid-out ancestor's box, which is known to contain
    /// all of it, is reported instead.
    fn accessibility_bounds(&mut self, element: NodeRef) -> IntRect {
        self.update_layout_if_known_stale();

        if self.has_layout_node(element) {
            return IntRect::of(self.bounding_client_rect(element));
        }

        let mut united = IntRect::default();
        let mut has_bare_text = false;
        for child in element.children() {
            if child.is_element() {
                // NB: A child that isn't rendered at all (display:none, so no layout node and not display:contents)
                //     has no box, and neither does anything inside it. Left in, its text would count as bare text below
                //     and pull the nearest laid-out ancestor's box into the union.
                if !self.has_layout_node(child) && !self.has_display_contents(child) {
                    continue;
                }
                let rect = self.accessibility_bounds(child);
                if !rect.is_empty() {
                    united = united.united(rect);
                }
            } else if is_text(child) && !self.is_uninteresting_whitespace_node(child) {
                has_bare_text = true;
            }
        }
        if !united.is_empty() && !has_bare_text {
            return united;
        }

        let mut ancestor = parent_element(element);
        while let Some(current) = ancestor {
            if self.has_layout_node(current) {
                return IntRect::of(self.bounding_client_rect(current));
            }
            ancestor = parent_element(current);
        }
        united
    }

    /// The row layout bound the text node `text` to.
    /// OPTIMIZATION: A build reads the row of every text node, which it does without a layout node for each.
    fn text_row(&self, text: NodeRef) -> Option<TextRow> {
        let (host, slot) = self.row_of(text)?;
        Some(TextRow { host, slot })
    }

    /// The union of a text node's rendered fragments in viewport space, through the getBoundingClientRect() transform,
    /// so a text leaf's box sits in the same space as every element's. That's the box Blink, WebKit and Gecko report
    /// for a text leaf (LayoutText::LocalBoundingBoxRectForAccessibility unions its line-box rects;
    /// AccessibilityRenderObject::boundingBoxRect takes RenderText::absoluteQuads; LocalAccessible::ParentRelativeBounds
    /// unions the text frame's in-flow rects). None when the text renders no fragment.
    fn text_bounding_client_rect(&mut self, row: &TextRow) -> Option<CssPixelRect> {
        // NB: The same test as getClientRects() of a range makes for a text node, see cssom_view.rs, for a row.
        let facts = self.facts();
        let can_skip_visual_context_update = facts.has_layout_root
            && row.host.paint_preparation().visual_contexts_need_update.get()
            && row.host.read_rows(forced_read(), false, |rows| {
                can_compute_client_rects_without_visual_context_update(
                    rows,
                    row.slot,
                    facts.viewport_x == 0 && facts.viewport_y == 0,
                )
            });
        let unmapped;
        let viewport_mapping = if can_skip_visual_context_update {
            unmapped = ResolvedViewportMapping::unmapped();
            &unmapped
        } else {
            self.ensure_viewport_mapping();
            self.viewport_mapping.as_ref()?
        };
        let range = TextRange {
            selection_state: SELECTION_STATE_FULL,
            range_start_offset: 0,
            range_end_offset: 0,
            filter_dom_start: 0,
            filter_dom_end: usize::MAX,
        };
        let mut united: Option<CssPixelRect> = None;
        row.host.read_rows(forced_read(), false, |rows| {
            text_range_rects(rows, row.slot, range, &viewport_mapping.mapping(), |rect| {
                united = Some(match united {
                    Some(mut united) => {
                        united.unite(rect);
                        united
                    }
                    None => rect,
                });
            });
        });
        united
    }

    /// The name and description that the accessibility tree reports for `element`.
    fn accessible_text(&mut self, element: NodeRef) -> (ak::Utf16String, ak::Utf16String) {
        accessible_text(self.main_thread, self.context, element)
    }

    /// The accessibility tree as JSON, for the inspector.
    fn tree_as_json(&mut self, nodes: &RootedNodes<'_>, shape: &TreeShape) -> Vec<u16> {
        let mut out = Vec::new();
        if nodes.is_empty() {
            push_ascii(&mut out, r#"{"type":"element","role":"document"}"#);
            return out;
        }

        enum Step {
            Open { index: u32, is_first: bool },
            Close { has_children: bool },
        }
        let mut steps = vec![Step::Open {
            index: 0,
            is_first: true,
        }];
        while let Some(step) = steps.pop() {
            let (index, is_first) = match step {
                Step::Open { index, is_first } => (index, is_first),
                Step::Close { has_children } => {
                    push_ascii(&mut out, if has_children { "]}" } else { "}" });
                    continue;
                }
            };
            if !is_first {
                out.push(u16::from(b','));
            }
            let node = nodes.get(index as usize);
            if node.is_element() {
                // NB: The tree's membership was decided when it was built, and a select's options and optgroups are in
                //     it without passing include_in_accessibility_tree(): they have no layout node while the popup is
                //     closed. So, membership isn't checked again here.
                push_ascii(&mut out, r#"{"type":"element","name":"#);
                let role = role_or_default(self.main_thread, node);
                let (name, name_used_title) = accessible_name(self.main_thread, self.context, node, true);
                push_json_string(&mut out, units_iter(name.as_units()));
                push_ascii(&mut out, r#","description":"#);
                let description = accessible_description(self.main_thread, self.context, node, name_used_title);
                push_json_string(&mut out, units_iter(description.as_units()));
                push_ascii(&mut out, r#","role":"#);
                let role = match role {
                    Some(role) if !is_abstract_role(role) => role_name(role),
                    _ if is_frame_element(node) => "iframe",
                    _ => "",
                };
                push_json_string(&mut out, role.bytes().map(u16::from));
            } else {
                push_ascii(&mut out, r#"{"type":"text","name":"#);
                push_json_string(&mut out, units_iter(node.read(self.main_thread).data().units()));
                push_ascii(&mut out, r#","role":"text leaf""#);
            }
            push_ascii(&mut out, &format!(r#","id":{}"#, unique_id(self.main_thread, node)));

            let has_children = node.first_child().is_some();
            steps.push(Step::Close { has_children });
            if has_children {
                push_ascii(&mut out, r#","children":["#);
                let children: Vec<u32> = shape
                    .children(index)
                    .filter(|&child| !self.is_uninteresting_whitespace_node(nodes.get(child as usize)))
                    .collect();
                for (position, &child) in children.iter().enumerate().rev() {
                    steps.push(Step::Open {
                        index: child,
                        is_first: position == 0,
                    });
                }
            }
        }
        out
    }

    /// Whether a child of the tree stays out of the node data: whitespace of no interest, and the text of the head.
    fn should_skip_child_in_node_data(&self, child: NodeRef) -> bool {
        if self.is_uninteresting_whitespace_node(child) {
            return true;
        }
        if is_text(child) {
            let mut ancestor = child.parent();
            while let Some(current) = ancestor {
                if current.class_id() == NodeClassId::HTMLHeadElement {
                    return true;
                }
                ancestor = current.parent();
            }
        }
        false
    }

    /// Hands `sink` the data of each node of the tree, each before its subtree, and its children in order.
    fn tree_as_node_data(
        &mut self,
        nodes: &RootedNodes<'_>,
        shape: &TreeShape,
        sink: *mut c_void,
        keeps_records: bool,
    ) {
        if nodes.is_empty() {
            // NB: An empty document has a root document node of its own.
            let mut is_password = false;
            // SAFETY: The sink and the document are live.
            unsafe { (self.callbacks.begin_node)(sink, self.document.cell(), false, &mut is_password) };
            let fields = AccessibilityFields {
                role: to_fly_string("document"),
                ..default_fields()
            };
            // SAFETY: The sink is live.
            unsafe { (self.callbacks.set_fields)(sink, &fields) };
            let end = AccessibilityNodeEnd {
                parent_id: -1,
                bounds_x: 0,
                bounds_y: 0,
                bounds_width: 0,
                bounds_height: 0,
                is_focused: false,
                caret_offset: -1,
                selection_start: -1,
                selection_end: -1,
                has_text_control_range: false,
                text_control_start_utf16: 0,
                text_control_end_utf16: 0,
                text_control_origin_x: 0,
                text_control_origin_y: 0,
                child_ids: ak::Span::default(),
                record_version: 0,
                has_geometry_version: true,
                geometry_version: 0,
            };
            // SAFETY: The sink is live.
            unsafe { (self.callbacks.end_node)(sink, &end) };
            return;
        }

        // NB: A page's DOM can be many thousands of levels deep, so the walk keeps a stack of its own rather than
        //     recursing, as a frame per level would exhaust the thread's stack. Each node still to visit is on it with
        //     its parent's ID and the point its parent's children's bounds are relative to.
        let mut pending: Vec<(u32, i64, (i32, i32))> = vec![(0, -1, (0, 0))];
        while let Some((index, parent_id, parent_origin)) = pending.pop() {
            let children: Vec<u32> = shape
                .children(index)
                .filter(|&child| !self.should_skip_child_in_node_data(nodes.get(child as usize)))
                .collect();
            let (id, origin) = self.node_data(
                nodes.get(index as usize),
                &children,
                nodes,
                parent_id,
                parent_origin,
                sink,
                keeps_records,
            );
            pending.extend(children.iter().rev().map(|&child| (child, id, origin)));
        }
    }

    /// Hands `sink` the data of `node`, and answers its ID and the point its children's bounds are relative to.
    #[allow(clippy::too_many_arguments, reason = "the walk state of one node")]
    fn node_data(
        &mut self,
        node: NodeRef,
        children: &[u32],
        nodes: &RootedNodes<'_>,
        parent_id: i64,
        parent_origin: (i32, i32),
        sink: *mut c_void,
        keeps_records: bool,
    ) -> (i64, (i32, i32)) {
        let id = unique_id(self.main_thread, node);
        // NB: While an assistive technology consumes the tree, it's rebuilt after every change to the page. So what
        //     each node's data holds is kept from one build to the next until a change to the node or its style could
        //     alter it, and only the fields that can change without one are computed again.
        let mut is_password = false;
        // SAFETY: The sink and the node are live.
        let mut record_version =
            unsafe { (self.callbacks.begin_node)(sink, node.cell(), keeps_records, &mut is_password) };
        let mut bounds = IntRect::default();
        let mut is_focused = false;
        let mut geometry_version;
        if record_version != 0 {
            (bounds, is_focused, geometry_version) = self.volatile_fields(node, sink);
        } else {
            let mut text_geometry_from_lines = false;
            let mut geometry = if is_text(node) { None } else { Some(0) };
            if node.is_element() {
                let fields;
                (fields, bounds) = self.element_fields(node, sink);
                is_password = fields.is_password;
                // SAFETY: The sink is live.
                unsafe { (self.callbacks.set_fields)(sink, &fields.as_ffi()) };
                // NB: Only the element that has the focus is focused, not the body that activeElement falls back to when
                //     nothing does. Focus is on the document then, and the bridges hand the AT the document root, as
                //     Gecko, WebKit, and Blink do (FocusManager::FocusedDOMNode() / AccessibilityNodeObject::isFocused() /
                //     AXNodeObject::IsFocused()).
                is_focused = self.is_focused(node);
            } else if is_text(node) {
                let fields = AccessibilityFields {
                    role: to_fly_string("text leaf"),
                    ..default_fields()
                };
                // SAFETY: The sink is live.
                unsafe { (self.callbacks.set_fields)(sink, &fields) };
                let data = node.read(self.main_thread).data().to_utf16_string();
                // SAFETY: The sink is live.
                unsafe { (self.callbacks.set_text)(sink, None, data.clone().into_raw(), 0) };

                // NB: A text leaf's box is the union of its rendered lines, set below once those are known. Until then,
                //     and for good when the text renders no line, the parent element's box stands in.
                if let Some(parent) = parent_element(node) {
                    bounds = self.accessibility_bounds(parent);
                    // NB: Text formatting is read from the parent element's computed style. Text leaves inherit all
                    //     their formatting from their containing element. So this covers the common case: mixed inline
                    //     text and formatting changes. <p>Hello <b>world</b>: "Hello " and "world" are separate text
                    //     leaves with different styles.
                    if let Some(font) = self.text_style(parent, sink) {
                        let text = data.to_utf16();
                        let row = self.text_row(node);
                        text_geometry_from_lines = self.text_geometry(
                            &text,
                            font.as_ref(),
                            row.as_ref(),
                            TextGeometryTarget::Leaf(&mut bounds),
                            sink,
                        );
                    }
                }
            }
            if keeps_records {
                // SAFETY: The sink and the node are live.
                record_version = unsafe { (self.callbacks.keep_record)(sink, node.cell()) };
                // NB: The text's geometry is kept with its record right away, so the next build reuses it rather than
                //     computing it again.
                if text_geometry_from_lines
                    && let Some(row) = self.text_row(node)
                    && let Some(sources) = self.text_geometry_sources(&row)
                {
                    geometry = self.keep_text_geometry(node, sources, sink);
                }
            }
            geometry_version = geometry;
        }

        let is_text_control = match node.class_id() {
            NodeClassId::HTMLInputElement => {
                let type_state = type_state(node);
                facts(type_state) & INPUT_FACT_SELECTION_APPLIES != 0 || type_state == INPUT_TYPE_STATE_EMAIL
            }
            NodeClassId::HTMLTextAreaElement => true,
            _ => false,
        };
        let mut control_origin = (0, 0);
        let has_text_control_range = is_text_control && !is_password;
        let (text_control_start_utf16, text_control_end_utf16) = if has_text_control_range {
            geometry_version = self.text_control_geometry(node, bounds, &mut control_origin, sink);
            let core = text_control_core(&node);
            (core.selection_start(), core.selection_end())
        } else {
            (0, 0)
        };
        let (caret_offset, selection_start, selection_end) =
            self.caret_and_selection(node, is_focused && is_text_control, is_password);

        let child_ids: Vec<i64> = children
            .iter()
            .map(|&child| unique_id(self.main_thread, nodes.get(child as usize)))
            .collect();

        // OPTIMIZATION: A node's bounds go out relative to its nearest ancestor that has bounds, so a layout that moves
        //               a subtree, or a scroll, changes the data of only the nodes at the top of it: see
        //               AccessibilityNodeData::bounds.
        let origin = if bounds == IntRect::default() {
            parent_origin
        } else {
            let origin = (bounds.x, bounds.y);
            bounds.x -= parent_origin.0;
            bounds.y -= parent_origin.1;
            origin
        };

        let end = AccessibilityNodeEnd {
            parent_id,
            bounds_x: bounds.x,
            bounds_y: bounds.y,
            bounds_width: bounds.width,
            bounds_height: bounds.height,
            is_focused,
            caret_offset,
            selection_start,
            selection_end,
            has_text_control_range,
            text_control_start_utf16,
            text_control_end_utf16,
            text_control_origin_x: control_origin.0,
            text_control_origin_y: control_origin.1,
            child_ids: ak::Span::new(&child_ids),
            record_version,
            has_geometry_version: geometry_version.is_some(),
            geometry_version: geometry_version.unwrap_or(0),
        };
        // SAFETY: The sink is live.
        unsafe { (self.callbacks.end_node)(sink, &end) };
        (id, origin)
    }

    /// The caret offset of `node`, and the start and end of the selection in it, in characters, or -1.
    fn caret_and_selection(&mut self, node: NodeRef, is_focused_control: bool, is_password: bool) -> (i32, i32, i32) {
        if is_focused_control {
            let value = relevant_value(self.main_thread, node);
            let text = value.to_utf16();
            // NB: The focus of the selection, which is where the caret is, and not the later of its two ends.
            let offset = (text_control_core(&node).selection_end.get() as usize).min(text.len());
            // NB: The caret of a password field is an offset into its mask.
            let character_offset = if is_password {
                password_mask_offset(&text, offset)
            } else {
                code_point_offset_of(&text, offset)
            };
            return (character_offset as i32, -1, -1);
        }
        let Some(selection) = get_selection(self.document) else {
            return (-1, -1, -1);
        };
        let Some((focus_node, focus_offset)) = selection.focus_point(self.main_thread) else {
            return (-1, -1, -1);
        };
        if focus_node != node {
            return (-1, -1, -1);
        }
        // NB: DOM offsets into text nodes are UTF-16 code-unit offsets, but AT-SPI2 expects Unicode character offsets.
        //     For ASCII and BMP, those two match; but they diverge for astral-plane code points (emoji, etc.), where
        //     one code point occupies two UTF-16 code units.
        let text = is_text(node).then(|| units_to_vec(node.read(self.main_thread).data().units()));
        let to_character_offset = |offset: u32| -> i32 {
            match &text {
                Some(text) => code_point_offset_of(text, (offset as usize).min(text.len())) as i32,
                None => offset as i32,
            }
        };
        let caret_offset = to_character_offset(focus_offset);
        if !selection.is_collapsed_steps(self.main_thread)
            && let Some((anchor_node, anchor_offset)) = selection.anchor_point(self.main_thread)
            && anchor_node == focus_node
        {
            let anchor_offset = to_character_offset(anchor_offset);
            return (
                caret_offset,
                caret_offset.min(anchor_offset),
                caret_offset.max(anchor_offset),
            );
        }
        (caret_offset, -1, -1)
    }

    /// The fields that can change with nothing changing in the node itself or its style: its bounds and text geometry,
    /// which any layout can move, and whether it has the focus. They're computed again even for a node whose other
    /// fields are kept from the last build. Answers them, with the version of the text geometry, if any.
    fn volatile_fields(&mut self, node: NodeRef, sink: *mut c_void) -> (IntRect, bool, Option<u64>) {
        if node.is_element() {
            let bounds = self.accessibility_bounds(node);
            return (bounds, self.is_focused(node), Some(0));
        }
        if !is_text(node) {
            return (IntRect::default(), false, Some(0));
        }
        let Some(parent) = parent_element(node) else {
            return (IntRect::default(), false, Some(0));
        };
        let mut bounds = self.accessibility_bounds(parent);
        if as_element(self.main_thread, parent).installed_style().is_none() {
            return (bounds, false, Some(0));
        }
        let font = self.layout_font(parent);

        // NB: Text geometry is the costliest part of a build, so it is kept for as long as the lines it came from stay
        //     the same. Only its bounds are read again: They're viewport-relative, so scrolling moves them.
        let row = self.text_row(node);
        let sources = row.as_ref().and_then(|row| self.text_geometry_sources(row));
        if let Some(version) = self.reuse_text_geometry(node, sources.as_ref(), sink) {
            if let Some(row) = &row
                && let Some(own_box) = self.text_bounding_client_rect(row)
            {
                bounds = IntRect::of(own_box);
            }
            return (bounds, false, Some(version));
        }
        let text = node.read(self.main_thread).data().to_utf16_string();
        let from_lines = self.text_geometry(
            &text.to_utf16(),
            font.as_ref(),
            row.as_ref(),
            TextGeometryTarget::Leaf(&mut bounds),
            sink,
        );
        let Some(sources) = sources.filter(|_| from_lines) else {
            return (bounds, false, None);
        };
        (bounds, false, self.keep_text_geometry(node, sources, sink))
    }

    fn reuse_text_geometry(&self, node: NodeRef, sources: Option<&GeometrySources>, sink: *mut c_void) -> Option<u64> {
        let borrowed = sources?.borrowed();
        // SAFETY: The sink and the node are live, and the sources hold their line content.
        let version =
            unsafe { (self.callbacks.reuse_text_geometry)(sink, node.cell(), borrowed.as_ptr(), borrowed.len()) };
        (version != 0).then_some(version)
    }

    fn keep_text_geometry(&mut self, text: NodeRef, sources: GeometrySources, sink: *mut c_void) -> Option<u64> {
        let owned = sources.into_owned();
        // SAFETY: The sink and the node are live, and the sources pass their references to line content to C++.
        let version = unsafe { (self.callbacks.keep_text_geometry)(sink, text.cell(), owned.as_ptr(), owned.len()) };
        (version != 0).then_some(version)
    }

    /// What layout computes the character geometry of the text in `row` from, or None when that can't be told.
    fn text_geometry_sources(&self, row: &TextRow) -> Option<GeometrySources> {
        let mut sources = Vec::new();
        let known = row.host.read_rows(forced_read(), false, |rows| {
            text_geometry_sources(rows, row.slot, |content, x, y| sources.push((content, x, y)))
        });
        known.then_some(GeometrySources(sources))
    }

    /// The first available font of the layout node of `element`, if it has one.
    fn layout_font(&self, element: NodeRef) -> Option<libgfx_rust::font::FontHandle> {
        let (host, slot) = self.row_of(element)?;
        host.read_rows(forced_read(), false, |rows| {
            rows.node_style_if_live(slot).map(|style| style.first_available_font())
        })
    }

    /// Hands `sink` the text style of a text leaf whose parent is `parent`, where `parent` has a style, and answers the
    /// font of its layout node, if any.
    fn text_style(&mut self, parent: NodeRef, sink: *mut c_void) -> Option<Option<libgfx_rust::font::FontHandle>> {
        let font = self.layout_font(parent);
        let fields = {
            let style = as_element(self.main_thread, parent)
                .installed_style()?
                .computed_values();
            let font_values = style.font();
            let font_style = match font_values.font_style.style_value() {
                Some(StyleValueData::FontStyle { font_style, .. }) if *font_style == font_style_keyword::ITALIC => {
                    "italic"
                }
                Some(StyleValueData::FontStyle { font_style, .. }) if *font_style == font_style_keyword::OBLIQUE => {
                    "oblique"
                }
                _ => "normal",
            };
            let mut decoration = String::new();
            for &line in style.text_reset().text_decoration_lines.as_slice() {
                if !decoration.is_empty() {
                    decoration.push(' ');
                }
                decoration.push_str(match line {
                    text_decoration_line::UNDERLINE => "underline",
                    text_decoration_line::LINE_THROUGH => "line-through",
                    text_decoration_line::OVERLINE => "overline",
                    text_decoration_line::BLINK => "blink",
                    _ => "",
                });
            }
            if decoration.is_empty() {
                decoration.push_str("none");
            }
            let background_color = style.background_color();
            AccessibilityTextStyleFields {
                font: font.as_ref().map_or(core::ptr::null(), |font| font.as_raw()),
                font_size: to_flat_string(&ak::float_format::format_f64(font_values.font_size.to_double())).into_raw(),
                font_weight: to_flat_string(&ak::float_format::format_f64(font_values.font_weight)).into_raw(),
                font_style: to_flat_string(font_style).into_raw(),
                color: to_flat_string(&color_without_alpha(style.current_color())).into_raw(),
                background_color: raw_string_or_none(
                    (background_color >> 24 != 0).then(|| to_flat_string(&color_without_alpha(background_color))),
                ),
                text_decoration: to_flat_string(&decoration).into_raw(),
            }
        };
        // SAFETY: The sink is live, and the font is alive for the call.
        unsafe { (self.callbacks.set_text_style)(sink, &fields) };
        Some(font)
    }

    fn text_control_start_caret(&self, row: &TextRow, position: CaretPosition) -> Option<(CssPixelRect, IntRect)> {
        let mapping = self.viewport_mapping.as_ref()?.mapping();
        row.host.read_rows(forced_read(), false, |rows| {
            let caret = InlineCursor::new(rows).caret_rect(position)?;
            let viewport_rect = mapping.line_content_rect_to_viewport(
                rows,
                caret.owner,
                caret.node,
                caret.rect,
                ViewportSpace::LayoutViewport,
            );
            Some((caret.rect, IntRect::of(viewport_rect)))
        })
    }

    fn text_control_geometry(
        &mut self,
        control: NodeRef,
        bounds: IntRect,
        origin: &mut (i32, i32),
        sink: *mut c_void,
    ) -> Option<u64> {
        let empty = relevant_value_length(self.main_thread, control) == 0;
        let text = text_node(&control);
        let row = text.and_then(|text| self.text_row(text));
        self.ensure_viewport_mapping();
        let mut first = row.as_ref().and_then(|row| {
            self.text_control_start_caret(
                row,
                CaretPosition::Text {
                    text: row.slot,
                    offset: 0,
                    downstream: true,
                },
            )
        });
        if first.is_none() && empty {
            let container = if control.class_id() == NodeClassId::HTMLInputElement {
                input_shadow_tree::inner_text_element(control)
            } else {
                Some(control)
            };
            if let Some(row) = container.and_then(|node| self.text_row(node)) {
                first = self.text_control_start_caret(&row, CaretPosition::StartOfBox { node: row.slot });
            }
        }
        let Some((caret, viewport)) = first else {
            return Some(0);
        };
        *origin = (viewport.x - bounds.x, viewport.y - bounds.y);
        if empty {
            let geometry = TextGeometry {
                character_offsets: Vec::new(),
                line_break_character_offsets: vec![0],
                line_tops: vec![0],
                line_heights: vec![viewport.height],
                line_end_x: vec![0],
            };
            self.set_text_geometry(&geometry, sink);
            return Some(viewport.height as u64);
        }
        let row = row.as_ref()?;
        let sources = self.text_geometry_sources(row);
        if let Some(version) = self.reuse_text_geometry(control, sources.as_ref(), sink) {
            return Some(version);
        }
        let data = text?.read(self.main_thread).data().to_utf16_string();
        if !self.text_geometry(
            &data.to_utf16(),
            None,
            Some(row),
            TextGeometryTarget::Control(caret),
            sink,
        ) {
            return None;
        }
        self.keep_text_geometry(control, sources?, sink)
    }

    /// Positions are relative to a text leaf's own bounds or a control's first caret. Scrolling a control moves
    /// that caret within the control's box, but leaves the character offsets unchanged. Returns true for geometry
    /// from rendered lines, which the document can keep.
    fn text_geometry(
        &mut self,
        text: &[u16],
        font: Option<&libgfx_rust::font::FontHandle>,
        row: Option<&TextRow>,
        target: TextGeometryTarget<'_>,
        sink: *mut c_void,
    ) -> bool {
        // NB: Visual lines give the DOM offsets of each rendered line of this text node; the caret rect at a line's
        //     first offset gives that line's origin and height. Text that renders no lines falls back to a single-line
        //     font-metrics computation.
        let mut geometry = TextGeometry::default();
        let advance = |code_point: u32| font.map_or(0.0, |font| glyph_advance(font, code_point));

        // NB: The caret rect at a line's first offset is document-absolute and spans the height of the text on that
        //     line, which is what the line's geometry is read from here.
        let mut rendered_lines = row.map_or_else(Vec::new, |row| {
            row.host
                .read_rows(forced_read(), false, |rows| text_visual_lines(rows, row.slot))
        });
        // FIXME: Find why layout gives a line that ends before it starts. Its characters can't be placed, so skip it.
        rendered_lines.retain(|line| line.end_offset >= line.start_offset);

        if let Some(row) = row
            && let Some(first) = rendered_lines.first()
        {
            let (origin_x, origin_y, is_control) = match target {
                TextGeometryTarget::Control(caret) => (caret.x, caret.y, true),
                TextGeometryTarget::Leaf(bounds) => {
                    if let Some(own_box) = self.text_bounding_client_rect(row) {
                        *bounds = IntRect::of(own_box);
                    }
                    let (mut x, mut y) = (first.start_caret_rect.x, first.start_caret_rect.y);
                    for line in &rendered_lines {
                        x = x.min(line.start_caret_rect.x);
                        y = y.min(line.start_caret_rect.y);
                    }
                    (x, y, false)
                }
            };

            // NB: The document-absolute x where each DOM offset's character starts, and where each fragment's text
            //     ends, from the glyph runs layout shaped the text into.
            let mut start_x: Vec<Option<f32>> = vec![None; text.len() + 1];
            let mut fragment_end_x: Vec<Option<f32>> = vec![None; text.len() + 1];
            row.host.read_rows(forced_read(), false, |rows| {
                text_character_x_positions(rows, row.slot, |offset, x, is_fragment_end| {
                    let list = if is_fragment_end {
                        &mut fragment_end_x
                    } else {
                        &mut start_x
                    };
                    if let Some(entry) = list.get_mut(offset) {
                        *entry = Some(x);
                    }
                });
            });
            let origin_float_x = origin_x.to_float();
            let known_x =
                |list: &[Option<f32>], offset: usize| list.get(offset).copied().flatten().map(|x| x - origin_float_x);

            // NB: Where the rendered text last reached: the position of the characters no line renders.
            let mut rendered_end: Option<(i32, i32)> = None;
            let mut character_count = 0;
            let mut line_character_start = 0;
            let mut previous_line_start_offset = 0;
            for line in &rendered_lines {
                let rect = line.start_caret_rect;
                let line_top_y = rect.y.to_int() - origin_y.to_int();
                let line_left_x = rect.x.to_int() - origin_x.to_int();
                let line_height = rect.height.to_int();
                // NB: A visual line's offsets index the DOM data, which is what the text holds. Collapsed whitespace
                //     renders on no line: a line starts past any leading run, and its end offset excludes the run
                //     hanging at a soft wrap. Lines come in the order of their start offsets, so each one counts on
                //     from the line before it.
                let start = line.start_offset.min(text.len());
                line_character_start += code_points(&text[previous_line_start_offset.min(start)..start]).count();
                previous_line_start_offset = line.start_offset;
                // NB: Entry N is character N's position, so the characters no line renders take the position the
                //     rendered text last reached (a leading run: the first line's start), and the first line starts at
                //     character 0, leading run included.
                let gap_position = rendered_end.unwrap_or((line_left_x, line_top_y));
                while character_count < line_character_start {
                    geometry.character_offsets.extend([gap_position.0, gap_position.1]);
                    character_count += 1;
                }
                geometry
                    .line_break_character_offsets
                    .push(if geometry.line_break_character_offsets.is_empty() {
                        0
                    } else {
                        line_character_start as i32
                    });
                geometry.line_tops.push(line_top_y);
                geometry.line_heights.push(line_height);
                // NB: Each character's x is where layout's glyph run puts it. A character layout gives no position to
                //     (whitespace that collapsed away) takes no width: It sits where the next positioned character on
                //     the line starts, or where the line ends. Only a line layout positions nothing on (e.g. vertical
                //     text) falls back to advancing each character by its own width, shaped on its own.
                let end = line.end_offset.min(text.len());
                let mut line_code_points = Vec::new();
                let mut line_x = Vec::new();
                let mut code_unit_offset = start;
                for (code_point, length) in code_points(&text[start..end]) {
                    line_code_points.push(code_point);
                    line_x.push(known_x(&start_x, code_unit_offset));
                    code_unit_offset += length;
                }
                let line_end_x = known_x(&fragment_end_x, line.end_offset);
                let layout_positions_line = line_end_x.is_some() || line_x.iter().any(Option::is_some);

                let mut end_x = line_left_x as f32;
                if layout_positions_line {
                    let mut next_x = line_end_x;
                    for x in line_x.iter_mut().rev() {
                        if x.is_some() {
                            next_x = *x;
                        } else {
                            *x = next_x;
                        }
                    }
                    let mut previous_x: Option<f32> = None;
                    for x in &mut line_x {
                        if x.is_none() {
                            *x = Some(previous_x.unwrap_or(line_left_x as f32));
                        }
                        previous_x = *x;
                    }
                    end_x = line_end_x.unwrap_or(previous_x.unwrap_or(line_left_x as f32));
                } else {
                    for (x, &code_point) in line_x.iter_mut().zip(&line_code_points) {
                        *x = Some(end_x);
                        end_x += advance(code_point);
                    }
                }
                for x in &line_x {
                    geometry
                        .character_offsets
                        .extend([x.unwrap_or_default() as i32, line_top_y]);
                    character_count += 1;
                }
                if is_control {
                    geometry.line_end_x.push(end_x as i32);
                }
                rendered_end = Some((end_x as i32, line_top_y));
            }
            // NB: A trailing run that renders on no line, likewise.
            let total = code_points(text).count();
            if let Some(rendered_end) = rendered_end {
                while character_count < total {
                    geometry.character_offsets.extend([rendered_end.0, rendered_end.1]);
                    character_count += 1;
                }
            }
            self.set_text_geometry(&geometry, sink);
            return true;
        }
        if let TextGeometryTarget::Leaf(bounds) = target
            && font.is_some()
        {
            // NB: Without lines, a single line from font metrics.
            geometry.line_break_character_offsets.push(0);
            geometry.line_tops.push(0);
            geometry.line_heights.push(bounds.height);
            let mut cumulative = 0.0f32;
            for (code_point, _) in code_points(text) {
                geometry.character_offsets.extend([cumulative as i32, 0]);
                cumulative += advance(code_point);
            }
            self.set_text_geometry(&geometry, sink);
        }
        false
    }

    fn set_text_geometry(&self, geometry: &TextGeometry, sink: *mut c_void) {
        let fields = AccessibilityTextGeometryFields {
            character_offsets: ak::Span::new(&geometry.character_offsets),
            line_break_character_offsets: ak::Span::new(&geometry.line_break_character_offsets),
            line_tops: ak::Span::new(&geometry.line_tops),
            line_heights: ak::Span::new(&geometry.line_heights),
            line_end_x: ak::Span::new(&geometry.line_end_x),
        };
        // SAFETY: The sink is live.
        unsafe { (self.callbacks.set_text_geometry)(sink, &fields) };
    }

    /// The model of `table`, made once per build, by the table's unique ID.
    fn table_model(&mut self, table: NodeRef) -> i64 {
        let table_id = unique_id(self.main_thread, table);
        if self.table_models.contains_key(&table_id) {
            return table_id;
        }
        let mut model = TableModel::default();
        with_rooted_nodes(self.main_thread, |main_thread, rows| {
            table::for_each_row(main_thread, table, |row| {
                rows.push(row);
                ControlFlow::<()>::Continue(())
            });
            for index in 0..rows.len() {
                model
                    .row_indices
                    .insert(unique_id(main_thread, rows.get(index)), index as i32);
            }
        });

        // NB: Each table section is a row group, and so is each run of rows that are children of the table.
        let mut first_direct_row = None;
        for child in table.children() {
            if child.class_id() == NodeClassId::HTMLTableRowElement {
                first_direct_row.get_or_insert(child);
                continue;
            }
            if child.class_id() != NodeClassId::HTMLTableSectionElement {
                continue;
            }
            if let Some(first) = first_direct_row.take() {
                self.process_row_group(&mut model, Some(first), Some(child));
            }
            self.process_row_group(&mut model, child.first_child(), None);
        }
        if let Some(first) = first_direct_row {
            self.process_row_group(&mut model, Some(first), None);
        }
        self.table_models.insert(table_id, model);
        table_id
    }

    /// Places the cells of the rows of a row group, the row children of a parent from `first` up to, but not
    /// including, `end`.
    fn process_row_group(&mut self, model: &mut TableModel, first: Option<NodeRef>, end: Option<NodeRef>) {
        let siblings = || {
            let mut node = first;
            core::iter::from_fn(move || {
                let current = node.filter(|&current| Some(current) != end)?;
                node = current.next_sibling();
                Some(current)
            })
        };
        let is_row = |node: &NodeRef| node.class_id() == NodeClassId::HTMLTableRowElement;
        let row_count = siblings().filter(is_row).count() as i32;
        // NB: The row of the group up to which each column is covered by a cell of an earlier row.
        let mut column_covered_until_row: Vec<i32> = Vec::new();
        let mut row_in_group = 0;
        for row in siblings().filter(is_row) {
            let mut column = 0;
            for cell in row.children() {
                if cell.class_id() != NodeClassId::HTMLTableCellElement {
                    continue;
                }
                while (column as usize) < column_covered_until_row.len()
                    && column_covered_until_row[column as usize] > row_in_group
                {
                    column += 1;
                }
                let column_span = column_span(self.main_thread, cell);
                // NB: A rowspan of 0, or one that reaches past the last row of the row group, covers the rest of the
                //     group.
                let rows_left = row_count - row_in_group;
                let mut row_span = row_span(self.main_thread, cell);
                if row_span == 0 || row_span > rows_left {
                    row_span = rows_left;
                }
                model
                    .cell_slots
                    .insert(unique_id(self.main_thread, cell), (column, row_span));
                let covered_end = (column + column_span) as usize;
                if column_covered_until_row.len() < covered_end {
                    column_covered_until_row.resize(covered_end, 0);
                }
                for covered in &mut column_covered_until_row[column as usize..covered_end] {
                    *covered = row_in_group + row_span;
                }
                column += column_span;
                model.column_count = model.column_count.max(column);
            }
            row_in_group += 1;
        }
    }

    /// The fields of an element of the tree, and its bounds, handing `sink` its name and description.
    fn element_fields(&mut self, element: NodeRef, sink: *mut c_void) -> (ElementFields, IntRect) {
        let mut fields = ElementFields::default();
        // NB: role_or_default() already applies the presentational-role conflict rules: a none/presentation role on an
        //     element that's focusable or carries a global ARIA attribute is ignored, and the implicit role comes back
        //     in its place, as Blink/WebKit/Gecko do in AXObject::DetermineAriaRole() /
        //     AccessibilityNodeObject::determineAriaRoleAttribute() / nsAccessibilityService::CreateAccessible() before
        //     they fall back to the element's own implicit role.
        let role = role_or_default(self.main_thread, element);
        fields.role = match role {
            Some(role) if !is_abstract_role(role) => Some(role_name(role)),
            _ if is_frame_element(element) => Some("iframe"),
            _ => None,
        };
        fields.display = as_element(self.main_thread, element)
            .installed_style()
            .map(|style| display_to_string(style.computed_values().display()));

        // NB: While an assistive technology consumes the tree, it's rebuilt after every change to the page, so each
        //     element's name and description are kept from one build to the next until a change could alter them.
        // SAFETY: The sink and the element are live.
        if !unsafe { (self.callbacks.use_kept_text)(sink, element.cell()) } {
            let (name, description) = self.accessible_text(element);
            // SAFETY: The sink and the element are live.
            unsafe { (self.callbacks.set_text)(sink, Some(element.cell()), name.into_raw(), description.into_raw()) };
        }
        let bounds = self.accessibility_bounds(element);

        // NB: aria-level is a heading's level only on a heading. On a treeitem, row or listitem it's the item's depth,
        //     which the bridges expose as a hierarchical level (the ATK "level" object attribute, AXDisclosureLevel)
        //     and never as the node's value: the split WebKit (AccessibilityNodeObject::headingLevel() vs. AXCoreObject::
        //     hierarchicalLevel()), Blink (AXNodeObject::HeadingLevel() vs. AXNodeObject::HierarchicalLevel()) and Gecko
        //     (HTMLHeadingAccessible vs. GroupPosition().level) all make. On any other role aria-level is an author
        //     error and is ignored. A treeitem's depth isn't computed from its nesting yet, as Blink's
        //     HierarchicalLevel() does.
        let level = match attribute(as_element(self.main_thread, element), ak::fly_string_raw!("aria-level")) {
            Some(level) => parse_number::<i32>(level.units()),
            // NB: A heading element without an aria-level attribute has the default level of its tag name.
            None if element.class_id() == NodeClassId::HTMLHeadingElement => {
                let local_name = as_element(self.main_thread, element).local_name().units();
                Some(i32::from(local_name.code_unit_at(1)) - i32::from(b'0'))
            }
            None => None,
        };
        if let Some(level) = level.filter(|&level| level >= 1)
            && let Some(role) = role
        {
            match role {
                AriaRole::heading => fields.heading_level = level,
                AriaRole::treeitem | AriaRole::row | AriaRole::listitem => fields.hierarchical_level = level,
                _ => {}
            }
        }

        // https://www.w3.org/TR/wai-aria-1.2/#aria-live
        // NB: Only assertive, polite, and off are aria-live values. Any other value is ignored and the property treated
        //     as not present (ARIA 1.2, Handling Author Errors), so the role's implicit value applies. WebKit does the
        //     same (defaultLiveRegionStatusForRole(), with liveRegionStatusIsEnabled() admitting only polite and
        //     assertive); Blink and Gecko instead pass an unknown value through as the platform's live attribute for
        //     the AT to judge (AXObject::LiveRegionStatus(), nsAccUtils::SetLiveContainerAttributes()), an attribute
        //     our bridges don't expose. Here the value only decides whether a change is announced, and at which
        //     priority.
        let live =
            attribute(as_element(self.main_thread, element), ak::fly_string_raw!("aria-live")).and_then(|live| {
                ["assertive", "off", "polite"]
                    .into_iter()
                    .find(|&value| units_equal_ascii(live.units(), value))
            });
        // NB: ARIA 1.2 gives alert, log, and status a default aria-live in their Implicit Value for Role entries, and
        //     marquee and timer none. Blink, WebKit, and Gecko all make those two off (GetImplicitAriaLive(),
        //     defaultLiveRegionStatusForRole(), and the eOffLiveAttr rule of their role-map entries), so an update
        //     inside one isn't announced through an enclosing polite region, and so do we.
        let live = live.or(match role {
            Some(AriaRole::alert) => Some("assertive"),
            Some(AriaRole::log | AriaRole::status) => Some("polite"),
            Some(AriaRole::marquee | AriaRole::timer) => Some("off"),
            _ => None,
        });
        if let Some(live) = live {
            fields.details().live = Some(live.to_string());
        }

        // https://www.w3.org/TR/wai-aria-1.2/#aria-disabled
        if is_actually_disabled(self.main_thread, element)
            || attribute_is(self.main_thread, element, ak::fly_string_raw!("aria-disabled"), "true")
        {
            fields.is_disabled = true;
        }

        if element.class_id() == NodeClassId::HTMLTableCellElement {
            let column_span = column_span(self.main_thread, element);
            let row_span = row_span(self.main_thread, element);
            let details = fields.details();
            details.column_span = column_span;
            details.row_span = row_span;

            // NB: The cell's column, and its rows, in the table's slots. The index of its row is set on the row.
            if let Some(row) = element.parent()
                && row.class_id() == NodeClassId::HTMLTableRowElement
                && let Some(table) = table_of_row(row)
            {
                let table_id = self.table_model(table);
                let cell_id = unique_id(self.main_thread, element);
                if let Some(&(column, row_span)) = self.table_models[&table_id].cell_slots.get(&cell_id) {
                    let details = fields.details();
                    details.cell_column_index = column;
                    details.row_span = row_span;
                }
            }
        }

        if element.class_id() == NodeClassId::HTMLTableRowElement
            && let Some(table) = table_of_row(element)
        {
            let table_id = self.table_model(table);
            let row_id = unique_id(self.main_thread, element);
            if let Some(&index) = self.table_models[&table_id].row_indices.get(&row_id) {
                fields.details().table_row_index = index;
            }
        }

        if element.class_id() == NodeClassId::HTMLTableElement {
            self.table_fields(element, &mut fields);
        }

        // NB: The text a control now holds, which AT reads back as its value. A password field's is the mask the field
        //     renders, one U+25CF BLACK CIRCLE for each mark text_transform.rs draws, never the text typed, so an AT's
        //     caret and selection offsets stay valid without the password reaching every AT client. That's the
        //     rendered text WebKit (AccessibilityRenderObject::secureFieldValue()) and Blink
        //     (AXNodeObject::GetValueForControl() masks with the text-security character) hand out; Gecko
        //     (HTMLTextFieldAccessible::Value()) exposes no value for a password field at all.
        let is_input = element.class_id() == NodeClassId::HTMLInputElement;
        let input_type = is_input.then(|| type_state(element));
        match input_type {
            Some(
                INPUT_TYPE_STATE_TEXT
                | INPUT_TYPE_STATE_SEARCH
                | INPUT_TYPE_STATE_EMAIL
                | INPUT_TYPE_STATE_TELEPHONE
                | INPUT_TYPE_STATE_URL,
            ) => {
                let value = relevant_value(self.main_thread, element);
                if !value.is_empty() {
                    fields.details().value = Some(value);
                }
            }
            Some(INPUT_TYPE_STATE_PASSWORD) => {
                fields.is_password = true;
                let value = relevant_value(self.main_thread, element);
                let password = value.to_utf16();
                let length = password_mask_offset(&password, password.len());
                if length > 0 {
                    fields.details().value = Some(to_flat_string(&"\u{25CF}".repeat(length)));
                }
            }
            Some(_) => {}
            None if element.class_id() == NodeClassId::HTMLTextAreaElement => {
                let value = text_area::api_value(element);
                if !value.is_empty() {
                    fields.details().value = Some(value);
                }
            }
            None => {}
        }

        // NB: AtkValue fields for numeric-value elements.
        if element.class_id() == NodeClassId::HTMLProgressElement {
            let progress = gauges::progress_values(self.main_thread, element);
            let details = fields.details();
            details.value_numeric = Some(progress.value);
            details.value_minimum = Some(0.0);
            details.value_maximum = Some(progress.maximum);
        } else if element.class_id() == NodeClassId::HTMLMeterElement {
            let meter = gauges::meter_values(self.main_thread, element);
            let details = fields.details();
            details.value_numeric = Some(meter.actual);
            details.value_minimum = Some(meter.minimum);
            details.value_maximum = Some(meter.maximum);
        } else if let Some(input_type) = input_type {
            if input_type == INPUT_TYPE_STATE_RANGE {
                let value = input::value_as_number(element);
                let minimum = input::minimum(self.main_thread, element);
                let maximum = input::maximum(self.main_thread, element);
                let step = input::allowed_value_step(self.main_thread, element);
                let details = fields.details();
                details.value_numeric = Some(value);
                details.value_minimum = minimum;
                details.value_maximum = maximum;
                details.value_step = step;
            } else if input::value_as_number_applies(input_type) {
                // NB: An input whose value is not a number, such as an empty one, has a NaN valueAsNumber.
                let number = input::value_as_number(element);
                if !number.is_nan() {
                    fields.details().value_numeric = Some(number);
                }
                let parse = |name: usize| {
                    attribute(as_element(self.main_thread, element), name)
                        .and_then(|value| parse_number::<f64>(value.units()))
                };
                let (minimum, maximum, step) = (
                    parse(ak::fly_string_raw!("min")),
                    parse(ak::fly_string_raw!("max")),
                    parse(ak::fly_string_raw!("step")),
                );
                if let Some(minimum) = minimum {
                    fields.details().value_minimum = Some(minimum);
                }
                if let Some(maximum) = maximum {
                    fields.details().value_maximum = Some(maximum);
                }
                if let Some(step) = step {
                    fields.details().value_step = Some(step);
                }
            }
        }

        // NB: AtkSelection state. An option element carries the state in the host language; anything else, such as a
        //     role="option" element, carries it in aria-selected.
        // https://www.w3.org/TR/wai-aria-1.2/#aria-selected
        if element.class_id() == NodeClassId::HTMLOptionElement {
            fields.is_selected = option::selectedness(element);
        } else if has_attribute(self.main_thread, element, ak::fly_string_raw!("aria-selected")) {
            fields.is_selected = attribute_is(self.main_thread, element, ak::fly_string_raw!("aria-selected"), "true");
        }

        // NB: A checkbox or radio button carries the state in the host language, which wins over aria-checked. Any
        //     other element (including an input whose role's been overridden to one that's checkable) takes it from
        //     aria-checked.
        if matches!(
            input_type,
            Some(INPUT_TYPE_STATE_CHECKBOX | INPUT_TYPE_STATE_RADIO_BUTTON)
        ) {
            fields.checked_state = if is_indeterminate(element) {
                CHECKED_STATE_MIXED
            } else if is_checked(element) {
                CHECKED_STATE_CHECKED
            } else {
                CHECKED_STATE_UNCHECKED
            };
        } else if let Some(state) = self.tristate(element, ak::fly_string_raw!("aria-checked")) {
            fields.checked_state = state;
        }

        if element.class_id() == NodeClassId::HTMLDetailsElement {
            fields.expanded_state = if has_attribute(self.main_thread, element, ak::fly_string_raw!("open")) {
                EXPANDED_STATE_EXPANDED
            } else {
                EXPANDED_STATE_COLLAPSED
            };
        } else if attribute_is(self.main_thread, element, ak::fly_string_raw!("aria-expanded"), "true") {
            fields.expanded_state = EXPANDED_STATE_EXPANDED;
        } else if attribute_is(self.main_thread, element, ak::fly_string_raw!("aria-expanded"), "false") {
            fields.expanded_state = EXPANDED_STATE_COLLAPSED;
        }

        // NB: Editable/multi-line/read-only for text inputs and textareas and contenteditable.
        let is_readonly = has_attribute(self.main_thread, element, ak::fly_string_raw!("readonly"));
        let is_required = has_attribute(self.main_thread, element, ak::fly_string_raw!("required"));
        if let Some(input_type) = input_type {
            // NB: Only text-like inputs are "editable"; checkbox/radio/button/submit, etc., are form controls but not
            //     text-editable. AT-SPI2's EDITABLE state refers specifically to text editing.
            let is_text_type = matches!(
                input_type,
                INPUT_TYPE_STATE_TEXT
                    | INPUT_TYPE_STATE_SEARCH
                    | INPUT_TYPE_STATE_EMAIL
                    | INPUT_TYPE_STATE_PASSWORD
                    | INPUT_TYPE_STATE_TELEPHONE
                    | INPUT_TYPE_STATE_URL
                    | INPUT_TYPE_STATE_NUMBER
            );
            if is_text_type && !is_readonly {
                fields.is_editable = true;
            }
            if is_text_type && is_readonly {
                fields.is_read_only = true;
            }
            if is_required {
                fields.is_required = true;
            }
        } else if element.class_id() == NodeClassId::HTMLTextAreaElement {
            fields.is_editable = !is_readonly;
            fields.is_read_only = is_readonly;
            fields.is_required = is_required;
            fields.is_multi_line = true;
        } else if is_editable_or_editing_host(self.main_thread, element) {
            fields.is_editable = true;
            // NB: contenteditable elements default to multi-line.
            fields.is_multi_line = true;
        }

        // NB: A disabled control cannot be edited, whichever branch above decided it was editable.
        if fields.is_disabled {
            fields.is_editable = false;
        }

        // NB: aria-* overrides.
        if attribute_is(self.main_thread, element, ak::fly_string_raw!("aria-readonly"), "true") {
            fields.is_read_only = true;
            fields.is_editable = false;
        }
        if attribute_is(self.main_thread, element, ak::fly_string_raw!("aria-required"), "true") {
            fields.is_required = true;
        }
        if attribute_is(self.main_thread, element, ak::fly_string_raw!("aria-multiline"), "true") {
            fields.is_multi_line = true;
        }

        if attribute(
            as_element(self.main_thread, element),
            ak::fly_string_raw!("aria-invalid"),
        )
        .is_some_and(|invalid| !invalid.is_empty() && !units_equal_ascii(invalid.units(), "false"))
        {
            fields.is_invalid = true;
        }

        if element.class_id() == NodeClassId::HTMLSelectElement
            && has_attribute(self.main_thread, element, ak::fly_string_raw!("multiple"))
        {
            fields.is_multi_selectable = true;
        }
        if attribute_is(
            self.main_thread,
            element,
            ak::fly_string_raw!("aria-multiselectable"),
            "true",
        ) {
            fields.is_multi_selectable = true;
        }

        if let Some(state) = self.tristate(element, ak::fly_string_raw!("aria-pressed")) {
            fields.pressed_state = state;
        }

        if let Some(accesskey) =
            attribute_value(self.main_thread, element, ak::fly_string_raw!("accesskey")).filter(|key| !key.is_empty())
        {
            fields.details().keybinding = Some(accesskey);
        }

        if matches!(
            element.class_id(),
            NodeClassId::HTMLAnchorElement | NodeClassId::HTMLAreaElement
        ) {
            let url = hyperlink::href(self.main_thread, element);
            if !url.is_empty() {
                fields.details().url = Some(url);
            }
        }

        if element.class_id() == NodeClassId::HTMLHtmlElement
            && let Some(language) =
                attribute_value(self.main_thread, element, ak::fly_string_raw!("lang")).filter(|lang| !lang.is_empty())
        {
            fields.details().language = Some(language);
        }

        (fields, bounds)
    }

    /// The state that the ARIA attribute `name` of `element` gives: "true", "false" or "mixed", as a checked or pressed
    /// state.
    fn tristate(&self, element: NodeRef, name: usize) -> Option<u8> {
        let value = attribute(as_element(self.main_thread, element), name)?;
        [("true", 2), ("false", 1), ("mixed", 3)]
            .into_iter()
            .find(|&(text, _)| units_equal_ascii(value.units(), text))
            .map(|(_, state)| state)
    }

    fn table_fields(&mut self, table: NodeRef, fields: &mut ElementFields) {
        let table_id = self.table_model(table);
        let model_column_count = self.table_models[&table_id].column_count;
        let main_thread = &mut *self.main_thread;
        with_rooted_nodes(main_thread, |main_thread, rows| {
            table::for_each_row(main_thread, table, |row| {
                rows.push(row);
                ControlFlow::<()>::Continue(())
            });
            let details = fields.details();
            details.table_row_count = rows.len() as i32;
            // NB: The column count is the maximum over all rows of their summed column spans.
            let mut max_columns = 0;
            for row in rows.as_slice() {
                let columns = row
                    .children()
                    .filter(|cell| cell.class_id() == NodeClassId::HTMLTableCellElement)
                    .map(|cell| column_span(main_thread, cell))
                    .sum::<i32>();
                max_columns = max_columns.max(columns);
            }
            // NB: Cells pushed right by row spans from earlier rows widen the table past the widest row.
            details.table_column_count = max_columns.max(model_column_count);

            for child in table.children() {
                if child.is_element() {
                    let qualified_name = child
                        .element_core()
                        .map(|core| core.qualified_name().as_string().units());
                    if qualified_name.is_some_and(|name| equals_ignoring_case(name, "caption")) {
                        details.table_caption_id = unique_id(main_thread, child);
                        break;
                    }
                }
            }

            if let Some(summary) = attribute_value(main_thread, table, ak::fly_string_raw!("summary")) {
                details.table_summary = Some(summary);
            }

            // NB: Column headers: the first row's th cells (or any row with explicit scope=col). Row headers: the
            //     first th cell in each row (or any cell with scope=row).
            let mut column_header_ids = vec![-1i64; max_columns.max(0) as usize];
            let mut row_header_ids = vec![-1i64; rows.len()];
            for (row_index, row_header_id) in row_header_ids.iter_mut().enumerate() {
                let row = rows.get(row_index);
                let mut column_index = 0;
                for cell in row.children() {
                    if cell.class_id() != NodeClassId::HTMLTableCellElement {
                        continue;
                    }
                    let cell_id = unique_id(main_thread, cell);
                    let is_th = cell
                        .element_core()
                        .is_some_and(|core| equals_ignoring_case(core.qualified_name().as_string().units(), "th"));
                    let scope = attribute(as_element(main_thread, cell), ak::fly_string_raw!("scope"));
                    let scope_is = |value: &str| scope.is_some_and(|scope| units_equal_ascii(scope.units(), value));
                    let scope_is_empty = scope.is_none_or(|scope| scope.is_empty());
                    if is_th && (scope_is("col") || (scope_is_empty && row_index == 0)) && column_index < max_columns {
                        column_header_ids[column_index as usize] = cell_id;
                    }
                    if is_th && (scope_is("row") || (scope_is_empty && column_index == 0)) {
                        *row_header_id = cell_id;
                    }
                    column_index += column_span(main_thread, cell);
                }
            }
            details.column_header_ids = column_header_ids;
            details.row_header_ids = row_header_ids;
        });
    }
}

const CHECKED_STATE_UNCHECKED: u8 = 1;
const CHECKED_STATE_CHECKED: u8 = 2;
const CHECKED_STATE_MIXED: u8 = 3;
const EXPANDED_STATE_COLLAPSED: u8 = 1;
const EXPANDED_STATE_EXPANDED: u8 = 2;

/// The details of the node data of an element, as Rust holds them until it hands them over.
struct ElementDetails {
    value: Option<ak::Utf16String>,
    url: Option<ak::Utf16String>,
    language: Option<ak::Utf16String>,
    live: Option<String>,
    keybinding: Option<ak::Utf16String>,
    table_summary: Option<ak::Utf16String>,
    column_span: i32,
    row_span: i32,
    cell_column_index: i32,
    table_row_index: i32,
    table_row_count: i32,
    table_column_count: i32,
    table_caption_id: i64,
    column_header_ids: Vec<i64>,
    row_header_ids: Vec<i64>,
    value_numeric: Option<f64>,
    value_minimum: Option<f64>,
    value_maximum: Option<f64>,
    value_step: Option<f64>,
}

impl Default for ElementDetails {
    fn default() -> Self {
        Self {
            value: None,
            url: None,
            language: None,
            live: None,
            keybinding: None,
            table_summary: None,
            column_span: 1,
            row_span: 1,
            cell_column_index: -1,
            table_row_index: -1,
            table_row_count: -1,
            table_column_count: -1,
            table_caption_id: -1,
            column_header_ids: Vec::new(),
            row_header_ids: Vec::new(),
            value_numeric: None,
            value_minimum: None,
            value_maximum: None,
            value_step: None,
        }
    }
}

/// The fields of the node data of an element, as Rust holds them until it hands them over.
#[derive(Default)]
struct ElementFields {
    role: Option<&'static str>,
    display: Option<ak::Utf16String>,
    heading_level: i32,
    hierarchical_level: i32,
    checked_state: u8,
    expanded_state: u8,
    pressed_state: u8,
    is_disabled: bool,
    is_selected: bool,
    is_editable: bool,
    is_multi_line: bool,
    is_password: bool,
    is_read_only: bool,
    is_required: bool,
    is_invalid: bool,
    is_multi_selectable: bool,
    details: Option<ElementDetails>,
}

impl ElementFields {
    fn details(&mut self) -> &mut ElementDetails {
        self.details.get_or_insert_with(ElementDetails::default)
    }

    fn as_ffi(&self) -> AccessibilityFields<'_> {
        let string = |text: &Option<ak::Utf16String>| raw_string_or_none(text.clone());
        let mut fields = AccessibilityFields {
            role: self.role.map_or(0, to_fly_string),
            display: self
                .display
                .as_ref()
                .map_or(0, |display| ak::Utf16FlyString::from_utf16_string(display).into_raw()),
            heading_level: self.heading_level,
            hierarchical_level: self.hierarchical_level,
            checked_state: self.checked_state,
            expanded_state: self.expanded_state,
            pressed_state: self.pressed_state,
            is_disabled: self.is_disabled,
            is_selected: self.is_selected,
            is_editable: self.is_editable,
            is_multi_line: self.is_multi_line,
            is_password: self.is_password,
            is_read_only: self.is_read_only,
            is_required: self.is_required,
            is_invalid: self.is_invalid,
            is_multi_selectable: self.is_multi_selectable,
            ..default_fields()
        };
        if let Some(details) = &self.details {
            fields.has_details = true;
            fields.details = AccessibilityDetailsFields {
                value: string(&details.value),
                url: string(&details.url),
                language: string(&details.language),
                live: details
                    .live
                    .as_deref()
                    .map_or(0, |live| to_flat_string(live).into_raw()),
                keybinding: string(&details.keybinding),
                table_summary: string(&details.table_summary),
                column_span: details.column_span,
                row_span: details.row_span,
                cell_column_index: details.cell_column_index,
                table_row_index: details.table_row_index,
                table_row_count: details.table_row_count,
                table_column_count: details.table_column_count,
                table_caption_id: details.table_caption_id,
                column_header_ids: ak::Span::new(&details.column_header_ids),
                row_header_ids: ak::Span::new(&details.row_header_ids),
                has_value_numeric: details.value_numeric.is_some(),
                value_numeric: details.value_numeric.unwrap_or_default(),
                has_value_minimum: details.value_minimum.is_some(),
                value_minimum: details.value_minimum.unwrap_or_default(),
                has_value_maximum: details.value_maximum.is_some(),
                value_maximum: details.value_maximum.unwrap_or_default(),
                has_value_step: details.value_step.is_some(),
                value_step: details.value_step.unwrap_or_default(),
            };
        }
        fields
    }
}

fn to_fly_string(text: &str) -> usize {
    ak::Utf16FlyString::from_utf8(text).into_raw()
}

fn default_fields() -> AccessibilityFields<'static> {
    AccessibilityFields {
        role: 0,
        display: 0,
        heading_level: 0,
        hierarchical_level: 0,
        checked_state: 0,
        expanded_state: 0,
        pressed_state: 0,
        is_disabled: false,
        is_selected: false,
        is_editable: false,
        is_multi_line: false,
        is_password: false,
        is_read_only: false,
        is_required: false,
        is_invalid: false,
        is_multi_selectable: false,
        has_details: false,
        details: AccessibilityDetailsFields {
            value: 0,
            url: 0,
            language: 0,
            live: 0,
            keybinding: 0,
            table_summary: 0,
            column_span: 1,
            row_span: 1,
            cell_column_index: -1,
            table_row_index: -1,
            table_row_count: -1,
            table_column_count: -1,
            table_caption_id: -1,
            column_header_ids: ak::Span::default(),
            row_header_ids: ak::Span::default(),
            has_value_numeric: false,
            value_numeric: 0.0,
            has_value_minimum: false,
            value_minimum: 0.0,
            has_value_maximum: false,
            value_maximum: 0.0,
            has_value_step: false,
            value_step: 0.0,
        },
    }
}

/// The name and description that the accessibility tree reports for `element`.
fn accessible_text(
    main_thread: &mut MainThread<'_>,
    context: *const c_void,
    element: NodeRef,
) -> (ak::Utf16String, ak::Utf16String) {
    let mut name_used_title = false;
    let name = match element.class_id() {
        // NB: aria-label and aria-labelledby win over an option's own label/text, and accessible_name() resolves them
        //     even though the option has no layout node. For an option with neither, accessible_name() is unreliable
        //     (the option renders only in a popup), so its label attribute or text stands in.
        NodeClassId::HTMLOptionElement => {
            if has_attribute(main_thread, element, ak::fly_string_raw!("aria-label"))
                || has_attribute(main_thread, element, ak::fly_string_raw!("aria-labelledby"))
            {
                let name;
                (name, name_used_title) = accessible_name(main_thread, context, element, true);
                name
            } else {
                let label = option::label(main_thread, element);
                if label.is_empty() {
                    option::text(main_thread, element)
                } else {
                    label
                }
            }
        }
        // NB: Like an option, an optgroup only renders inside the popup, so accessible_name() comes back empty.
        NodeClassId::HTMLOptGroupElement => {
            attribute_value(main_thread, element, ak::fly_string_raw!("label")).unwrap_or_default()
        }
        _ => {
            let name;
            (name, name_used_title) = accessible_name(main_thread, context, element, true);
            name
        }
    };
    let name = {
        let units = name.to_utf16();
        let stripped = strip_ascii_whitespace(&units);
        if stripped.len() == units.len() {
            name.clone()
        } else {
            ak::Utf16String::from_utf16(stripped)
        }
    };
    let description = accessible_description(main_thread, context, element, name_used_title);
    (name, description)
}

/// The accessibility tree of `document` as JSON, as the raw word of a reference to a string that passes to the caller.
/// C++ passes the context of the accessible name computation, which the hooks read.
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_accessibility_tree_as_json(
    document: &NodeCell,
    context: *const c_void,
    callbacks: &AccessibilityTreeCallbacks,
) -> usize {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, document) = unsafe { main_thread_and_node(document) };
    let json = with_rooted_nodes(&mut main_thread, |main_thread, nodes| {
        with_rooted_nodes(main_thread, |main_thread, stack| {
            let mut build = Build::new(main_thread, document, context, callbacks);
            let shape = build.build_tree(nodes, stack);
            build.tree_as_json(nodes, &shape)
        })
    });
    ak::Utf16String::from_utf16(&json).into_raw()
}

/// Hands `sink` the node data of each node of the accessibility tree of `document`, through `callbacks`. Where
/// `keeps_records` says so, each node's data is restored from, and kept as, the record its document keeps of it.
///
/// # Safety
///
/// The document and the sink must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_accessibility_tree_build_node_data(
    document: &NodeCell,
    context: *const c_void,
    callbacks: &AccessibilityTreeCallbacks,
    sink: *mut c_void,
    keeps_records: bool,
) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, document) = unsafe { main_thread_and_node(document) };
    with_rooted_nodes(&mut main_thread, |main_thread, nodes| {
        with_rooted_nodes(main_thread, |main_thread, stack| {
            let mut build = Build::new(main_thread, document, context, callbacks);
            let shape = build.build_tree(nodes, stack);
            build.tree_as_node_data(nodes, &shape, sink, keeps_records);
        });
    });
}

/// The name and description that the accessibility tree reports for `element`, as raw words of references to strings
/// that pass to the caller.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_accessibility_tree_accessible_text(
    element: &NodeCell,
    context: *const c_void,
    name: &mut usize,
    description: &mut usize,
) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { main_thread_and_node(element) };
    let (element_name, element_description) = accessible_text(&mut main_thread, context, element);
    *name = element_name.into_raw();
    *description = element_description.into_raw();
}
