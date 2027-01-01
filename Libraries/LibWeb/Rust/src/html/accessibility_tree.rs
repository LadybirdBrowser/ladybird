/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The accessibility tree of a document: which nodes it exposes, and what it says of each, as JSON for the inspector
//! and as the node data the platform accessibility bridges consume, see accessibility_data.rs. The document keeps what
//! a build can reuse of the last one, see document_accessibility.rs.
//! https://www.w3.org/TR/wai-aria-1.2/#accessibility_tree

use crate::css::css_enums::{font_style_keyword, text_decoration_line, visibility};
use crate::css::css_pixels::CssPixelRect;
use crate::css::serialize::display_to_string;
use crate::css::style::PublishedBoxFacts;
use crate::css::style::sheet_input::host_if_made;
use crate::css::style_value::StyleValueData;
use crate::dom::cssom_view::{
    document_element, forced_read, layout_node, principal_box, viewport_mapping_of, viewport_scroll_offset,
};
use crate::dom::document::{UpdateLayoutReason, layout_is_known_stale, update_layout};
use crate::dom::editability::is_editable_or_editing_host;
use crate::dom::element::as_element;
use crate::dom::element_core::{
    INPUT_TYPE_STATE_CHECKBOX, INPUT_TYPE_STATE_EMAIL, INPUT_TYPE_STATE_NUMBER, INPUT_TYPE_STATE_PASSWORD,
    INPUT_TYPE_STATE_RADIO_BUTTON, INPUT_TYPE_STATE_RANGE, INPUT_TYPE_STATE_SEARCH, INPUT_TYPE_STATE_TELEPHONE,
    INPUT_TYPE_STATE_TEXT, INPUT_TYPE_STATE_URL,
};
use crate::dom::entry_node::EntryNode;
use crate::dom::event_listeners::has_event_listener_of_type_in;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_directory::unique_id;
use crate::dom::node_ref::NodeRef;
use crate::dom::queries::flat_tree_parent;
use crate::dom::rooted_nodes::{RootedNodes, with_rooted_nodes};
use crate::dom::slots::{assign_slottables_if_needed, assigned_node, assigned_node_count};
use crate::dom::strings::units_equal_ascii;
use crate::html::accessibility_changes::{ChangeTracker, NodeChange};
use crate::html::accessibility_data::{
    AccessibilityNodeFields, AccessibilityRect, CHECKED_STATE_CHECKED, CHECKED_STATE_MIXED, CHECKED_STATE_UNCHECKED,
    EXPANDED_STATE_COLLAPSED, EXPANDED_STATE_EXPANDED, KeptNodeData, NodeData, NodeDataList, PRESSED_STATE_MIXED,
    PRESSED_STATE_NOT_PRESSED, PRESSED_STATE_PRESSED, PackedTextGeometry, TextControlSelection, TextGeometry,
    TextStyle,
};
use crate::html::accessible_name::{
    TextSources, accessible_description, accessible_name, accessible_name_with_sources,
};
use crate::html::aria_attributes::has_global_aria_attribute;
use crate::html::aria_role::{AriaRole, is_abstract_role, role_name, role_or_default};
use crate::html::document_accessibility::{AccessibleText, DocumentAccessibility, GeometrySources, is_consumed};
use crate::html::form_controls::is_actually_disabled;
use crate::html::input_state::{INPUT_FACT_SELECTION_APPLIES, facts, type_state};
use crate::html::microsyntaxes::{table_cell_column_span, table_cell_row_span};
use crate::html::navigable_container::{content_navigable, node_navigable};
use crate::html::presentational_hints::attribute;
use crate::html::radio_button_group::{is_checked, is_indeterminate};
use crate::html::text_control::{relevant_value, relevant_value_length, text_control_core, text_node};
use crate::html::{gauges, html_text_area_element, hyperlink, input, input_shadow_tree, option, table};
use crate::layout::node_data::NodeSlotId;
use crate::layout::query::inline_cursor::{CaretPosition, InlineCursor};
use crate::layout::script_entries::{
    TextRange, text_character_x_positions, text_geometry_sources, text_range_rects, text_visual_lines,
};
use crate::layout::text_chunker::GraphemeSegmenter;
use crate::painting::client_rects::{bounding_client_rect, can_compute_client_rects_without_visual_context_update};
use crate::painting::paint_read::{GeometryRead as _, PaintRead};
use crate::painting::paintable_data::SELECTION_STATE_FULL;
use crate::painting::viewport_mapping::{ResolvedViewportMapping, ViewportSpace};
use crate::render_state::DocumentHost;
use crate::selection::core::get_selection;
use crate::stage::MainThread;
use crate::stage::MayRunScript;
use ak::Utf16StringUnits;
use core::ffi::c_void;
use core::ops::ControlFlow;
use std::collections::HashMap;
use std::rc::Rc;

// NB: Build::tristate() reads both kinds of state.
const _: () = assert!(
    PRESSED_STATE_NOT_PRESSED == CHECKED_STATE_UNCHECKED
        && PRESSED_STATE_PRESSED == CHECKED_STATE_CHECKED
        && PRESSED_STATE_MIXED == CHECKED_STATE_MIXED
);

const NO_NODE: u32 = u32::MAX;

impl AccessibilityRect {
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
    main_thread: &'a mut MayRunScript<'b>,
    document: NodeRef,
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
pub(super) fn attribute_is(main_thread: &MainThread<'_>, element: NodeRef, name: usize, value: &str) -> bool {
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
pub(crate) fn is_ascii_whitespace(units: Utf16StringUnits<'_>) -> bool {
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

pub(crate) fn is_text(node: NodeRef) -> bool {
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
pub(crate) fn password_mask_offset(password: &[u16], offset: usize) -> usize {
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

enum TextGeometryTarget<'a> {
    Leaf(&'a mut AccessibilityRect),
    Control(CssPixelRect),
}

impl<'a, 'b> Build<'a, 'b> {
    fn new(main_thread: &'a mut MayRunScript<'b>, document: NodeRef) -> Self {
        Self {
            main_thread,
            document,
            viewport_mapping: None,
            table_models: HashMap::new(),
        }
    }

    /// NB: What a build computes for the nodes before this one, such as roles and accessible names, can leave layout
    ///     out of date, and the checks of the next node read it. Only layout known to be stale is updated, as asking
    ///     per node must stay cheap on a large tree.
    fn update_layout_if_known_stale(&mut self) {
        if layout_is_known_stale(self.document) {
            update_layout(
                self.main_thread,
                self.document,
                UpdateLayoutReason::InspectAccessibilityTree,
            );
            self.viewport_mapping = None;
        }
    }

    fn host(&self) -> Option<&'static DocumentHost> {
        host_if_made(self.document)
    }

    fn ensure_viewport_mapping(&mut self) {
        if self.viewport_mapping.is_some() {
            return;
        }
        let mapping = self.host().map_or_else(ResolvedViewportMapping::unmapped, |host| {
            viewport_mapping_of(self.main_thread, host, self.document)
        });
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

    fn is_displayed(&self, element: NodeRef) -> bool {
        element.read(self.main_thread).core().has_layout_box() || self.has_display_contents(element)
    }

    fn can_expose_children(&self, element: NodeRef) -> bool {
        // https://www.w3.org/TR/wai-aria-1.2/#tree_exclusion
        // The following elements are not exposed via the accessibility API and user agents MUST NOT include them in the accessibility tree: Elements, including their descendent elements, that have host language semantics specifying that the element is not displayed, such as CSS display:none, visibility:hidden, or the HTML hidden attribute.
        if !self.is_displayed(element) {
            return false;
        }
        if attribute_is(self.main_thread, element, ak::fly_string_raw!("aria-hidden"), "true") {
            return false;
        }
        as_element(self.main_thread, element)
            .installed_style()
            .is_none_or(|style| {
                let values = style.computed_values();
                !crate::layout::skips_contents(PublishedBoxFacts {
                    display: values.display(),
                    content_visibility: values.content_visibility(),
                })
            })
    }

    fn includes_select_child(&self, parent: NodeRef, child: NodeRef) -> bool {
        let is_option = child.class_id() == NodeClassId::HTMLOptionElement;
        let is_group =
            parent.class_id() == NodeClassId::HTMLSelectElement && child.class_id() == NodeClassId::HTMLOptGroupElement;
        (is_option || is_group)
            && !self.is_aria_hidden(child)
            && !has_attribute(self.main_thread, child, ak::fly_string_raw!("hidden"))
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
        if !self.is_displayed(element) {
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
        if (role.is_some() || has_global_aria_attribute(self.main_thread, element)) && not_aria_hidden {
            return true;
        }

        // NB: A navigable container that holds a document (an iframe, e.g.) is a tree node in its own right, as Gecko
        //     (nsAccessibilityService::CreateAccessible makes an OuterDocAccessible of an outer-doc frame), WebKit
        //     (AccessibilityRenderObject::isWidget() for a RenderWidget) and Blink
        //     (AXNodeObject::NativeRoleIgnoringAria() gives a frame Role::kIframe) expose it: the node the child
        //     document hangs off once the tree descends into iframes, and until then, the one that carries the focus
        //     when it moves into the iframe. An object or embed element showing anything but a document stays out.
        if element.class_id().is_a(NodeClassId::NavigableContainer) && content_navigable(element).is_some() {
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

        if not_aria_hidden && has_event_listener_of_type_in(element.into(), &[ak::fly_string_raw!("click")]) {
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
        if !self.can_expose_children(node) {
            return;
        }
        // https://drafts.csswg.org/css-contain-2/#valdef-content-visibility-hidden
        // The skipped contents of a content-visibility: hidden element are not accessible, as with display: none. Those
        // of a content-visibility: auto element stay accessible.
        if node.is_element()
            && crate::dom::element_visibility::skips_contents_for_content_visibility_hidden(self.main_thread, node)
        {
            return;
        }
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
            // NB: The children of a host whose user agent shadow tree stays out are slotted in it, where a slot may skip
            //     its contents, as that of a closed details element does.
            let has_internal_shadow_root = children_from == node && node.shadow_root().is_some();
            for child in children_from.children() {
                if (!elements_only || child.is_element())
                    && !(has_internal_shadow_root
                        && crate::dom::element_visibility::is_in_content_visibility_hidden_skipped_contents(
                            self.main_thread,
                            child,
                        ))
                {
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
                    for child in node.children() {
                        if !self.includes_select_child(node, child) {
                            continue;
                        }
                        let child_index = shape.append(nodes, child, index);
                        if child.class_id() == NodeClassId::HTMLOptGroupElement {
                            for option in child.children() {
                                if self.includes_select_child(child, option) {
                                    shape.append(nodes, option, child_index);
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

/// The box whose rect stands in for that of `slot`, a box or text in contents that an element with
/// content-visibility: auto skips. Those are exposed, but have no layout of their own.
fn box_skipping_unlaid_contents_around(host: &DocumentHost, slot: NodeSlotId) -> Option<NodeSlotId> {
    host.read_rows(forced_read(), false, |rows| {
        let nearest_laid_out = core::iter::successors(Some(slot), |&slot| {
            rows.node(slot)
                .map(|row| row.parent)
                .filter(|parent| !parent.is_invalid())
        })
        .find(|&slot| rows.paintable_row_is_populated(slot))?;
        (nearest_laid_out != slot && rows.node(nearest_laid_out)?.skips_contents).then_some(nearest_laid_out)
    })
}

impl Build<'_, '_> {
    /// The rect that getBoundingClientRect() answers for `element`, read from the layout as it is.
    fn bounding_client_rect(&mut self, element: NodeRef) -> CssPixelRect {
        if node_navigable(self.document).is_none() {
            return CssPixelRect::default();
        }
        self.ensure_viewport_mapping();
        let Some((host, slot)) = self.row_of(element) else {
            return CssPixelRect::default();
        };
        let slot = box_skipping_unlaid_contents_around(host, slot).unwrap_or(slot);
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
    fn accessibility_bounds(&mut self, element: NodeRef) -> AccessibilityRect {
        self.update_layout_if_known_stale();

        if self.has_layout_node(element) {
            return AccessibilityRect::of(self.bounding_client_rect(element));
        }

        let mut united = AccessibilityRect::default();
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
                return AccessibilityRect::of(self.bounding_client_rect(current));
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
        if let Some(skipping_box) = box_skipping_unlaid_contents_around(row.host, row.slot) {
            self.ensure_viewport_mapping();
            let viewport_mapping = self.viewport_mapping.as_ref()?;
            return Some(row.host.read_rows(forced_read(), false, |rows| {
                bounding_client_rect(rows, skipping_box, &viewport_mapping.mapping())
            }));
        }

        // NB: The same test as getClientRects() of a range makes for a text node, see cssom_view.rs, for a row.
        let can_skip_visual_context_update = self.document.cpp_flags().has_layout_box()
            && row.host.paint_preparation().visual_contexts_need_update.get()
            && row.host.read_rows(forced_read(), false, |rows| {
                can_compute_client_rects_without_visual_context_update(
                    rows,
                    row.slot,
                    viewport_scroll_offset(self.document).is_zero(),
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
                let (name, name_used_title) = accessible_name(self.main_thread, node);
                push_json_string(&mut out, units_iter(name.as_units()));
                push_ascii(&mut out, r#","description":"#);
                let description =
                    accessible_description(self.main_thread, node, name_used_title, &mut TextSources::default());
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

    /// Hands `receive` the data of each node of the tree, each before its subtree, and its children in order, along with
    /// the version of its record, or 0, and of its text geometry, if it is known.
    fn tree_as_node_data(
        &mut self,
        nodes: &RootedNodes<'_>,
        shape: &TreeShape,
        kept: Option<&DocumentAccessibility>,
        receive: &mut dyn FnMut(NodeData, u64, Option<u64>),
    ) {
        if nodes.is_empty() {
            // NB: An empty document has a root document node of its own.
            let mut data = NodeData::new(unique_id(self.main_thread, self.document));
            data.kept.role = Some("document");
            receive(data, 0, Some(0));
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
            let node = nodes.get(index as usize);
            let (mut data, record_version, geometry_version) = self.node_data(node, kept);
            data.parent_id = parent_id;
            data.child_ids = children
                .iter()
                .map(|&child| unique_id(self.main_thread, nodes.get(child as usize)))
                .collect();

            // OPTIMIZATION: A node's bounds go out relative to its nearest ancestor that has bounds, so a layout that
            //               moves a subtree, or a scroll, changes the data of only the nodes at the top of it: see
            //               NodeData::bounds.
            let mut origin = parent_origin;
            if data.bounds != AccessibilityRect::default() {
                origin = (data.bounds.x, data.bounds.y);
                data.bounds.x -= parent_origin.0;
                data.bounds.y -= parent_origin.1;
            }
            pending.extend(children.iter().rev().map(|&child| (child, data.id, origin)));
            receive(data, record_version, geometry_version);
        }
    }

    /// The data of `node`, but for its parent and its children, with its bounds relative to the viewport, and the
    /// versions of its record and its text geometry.
    fn node_data(&mut self, node: NodeRef, kept: Option<&DocumentAccessibility>) -> (NodeData, u64, Option<u64>) {
        let mut data = NodeData::new(unique_id(self.main_thread, node));
        // NB: While an assistive technology consumes the tree, it's rebuilt after every change to the page. So what
        //     each node's data holds is kept from one build to the next until a change to the node or its style could
        //     alter it, and only the fields that can change without one are computed again.
        let record = kept.and_then(|kept| kept.record(self.main_thread, node));
        let mut record_version = 0;
        let mut geometry_version;
        if let Some((record, version)) = record {
            data.kept = record;
            record_version = version;
            geometry_version = self.volatile_fields(node, kept, &mut data);
        } else {
            let mut text_geometry_from_lines = false;
            geometry_version = if is_text(node) { None } else { Some(0) };
            if node.is_element() {
                data.bounds = self.element_fields(node, kept, &mut data.kept);
                // NB: Only the element that has the focus is focused, not the body that activeElement falls back to when
                //     nothing does. Focus is on the document then, and the bridges hand the AT the document root, as
                //     Gecko, WebKit, and Blink do (FocusManager::FocusedDOMNode() / AccessibilityNodeObject::isFocused() /
                //     AXNodeObject::IsFocused()).
                data.is_focused = self.is_focused(node);
            } else if is_text(node) {
                data.kept.role = Some("text leaf");
                data.kept.name = node.read(self.main_thread).data().to_utf16_string();

                // NB: A text leaf's box is the union of its rendered lines, set below once those are known. Until then,
                //     and for good when the text renders no line, the parent element's box stands in.
                if let Some(parent) = parent_element(node) {
                    data.bounds = self.accessibility_bounds(parent);
                    // NB: Text formatting is read from the parent element's computed style. Text leaves inherit all
                    //     their formatting from their containing element. So this covers the common case: mixed inline
                    //     text and formatting changes. <p>Hello <b>world</b>: "Hello " and "world" are separate text
                    //     leaves with different styles.
                    if let Some((style, font)) = self.text_style(parent) {
                        data.kept.text_style = Some(match kept {
                            Some(kept) => kept.shared_text_style(style),
                            None => Rc::new(style),
                        });
                        let text = data.kept.name.to_utf16();
                        let row = self.text_row(node);
                        text_geometry_from_lines = self.text_geometry(
                            &text,
                            font.as_ref(),
                            row.as_ref(),
                            TextGeometryTarget::Leaf(&mut data.bounds),
                            &mut data.text_geometry,
                        );
                    }
                }
            }
            if let Some(kept) = kept {
                record_version = kept.keep_record(self.main_thread, node, data.kept.clone());
                // NB: The text's geometry is kept with its record right away, so the next build reuses it rather than
                //     computing it again.
                if text_geometry_from_lines
                    && let Some(row) = self.text_row(node)
                    && let Some(sources) = self.text_geometry_sources(&row)
                    && let Some(geometry) = &data.text_geometry
                {
                    geometry_version = kept.keep_text_geometry(self.main_thread, node, sources, geometry.clone());
                }
            }
        }

        let is_text_control = match node.class_id() {
            NodeClassId::HTMLInputElement => {
                let type_state = type_state(node);
                facts(type_state) & INPUT_FACT_SELECTION_APPLIES != 0 || type_state == INPUT_TYPE_STATE_EMAIL
            }
            NodeClassId::HTMLTextAreaElement => true,
            _ => false,
        };
        let is_password = data.kept.is_password;
        if is_text_control && !is_password {
            let mut origin = (0, 0);
            geometry_version =
                self.text_control_geometry(node, kept, data.bounds, &mut origin, &mut data.text_geometry);
            let core = text_control_core(&node);
            data.text_control_selection = Some(TextControlSelection {
                start_utf16: core.selection_start(),
                end_utf16: core.selection_end(),
                origin,
            });
        }
        (data.caret_offset, data.selection_start, data.selection_end) =
            self.caret_and_selection(node, data.is_focused && is_text_control, is_password);
        (data, record_version, geometry_version)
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

    /// Computes the fields that can change with nothing changing in the node itself or its style: its bounds and text
    /// geometry, which any layout can move, and whether it has the focus. They're computed again even for a node whose
    /// other fields are kept from the last build. Answers the version of the text geometry, if it is known.
    fn volatile_fields(
        &mut self,
        node: NodeRef,
        kept: Option<&DocumentAccessibility>,
        data: &mut NodeData,
    ) -> Option<u64> {
        if node.is_element() {
            data.bounds = self.accessibility_bounds(node);
            data.is_focused = self.is_focused(node);
            return Some(0);
        }
        if !is_text(node) {
            return Some(0);
        }
        let Some(parent) = parent_element(node) else {
            return Some(0);
        };
        data.bounds = self.accessibility_bounds(parent);
        if as_element(self.main_thread, parent).installed_style().is_none() {
            return Some(0);
        }

        // NB: Text geometry is the costliest part of a build, so it is kept for as long as the lines it came from stay
        //     the same. Only its bounds are read again: They're viewport-relative, so scrolling moves them.
        let row = self.text_row(node);
        let sources = row.as_ref().and_then(|row| self.text_geometry_sources(row));
        if let Some((geometry, version)) = self.kept_text_geometry(node, kept, sources.as_ref()) {
            data.text_geometry = Some(geometry);
            if let Some(row) = &row
                && let Some(own_box) = self.text_bounding_client_rect(row)
            {
                data.bounds = AccessibilityRect::of(own_box);
            }
            return Some(version);
        }
        let font = self.layout_font(parent);
        let from_lines = self.text_geometry(
            &data.kept.name.to_utf16(),
            font.as_ref(),
            row.as_ref(),
            TextGeometryTarget::Leaf(&mut data.bounds),
            &mut data.text_geometry,
        );
        let geometry = data.text_geometry.as_ref().filter(|_| from_lines)?;
        kept?.keep_text_geometry(self.main_thread, node, sources?, geometry.clone())
    }

    fn kept_text_geometry(
        &mut self,
        node: NodeRef,
        kept: Option<&DocumentAccessibility>,
        sources: Option<&GeometrySources>,
    ) -> Option<(Rc<PackedTextGeometry>, u64)> {
        kept?.text_geometry(self.main_thread, node, sources?)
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

    /// The text style of a text leaf whose parent is `parent`, where `parent` has a style, and the font of the layout
    /// node of `parent`, if any.
    fn text_style(&mut self, parent: NodeRef) -> Option<(TextStyle, Option<libgfx_rust::font::FontHandle>)> {
        let font = self.layout_font(parent);
        let text_style = {
            let style = as_element(self.main_thread, parent)
                .installed_style()?
                .computed_values();
            let font_values = style.font();
            let font_style = match font_values.font_style.optional_data() {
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
            TextStyle {
                font_family: font
                    .as_ref()
                    .map(|font| ak::Utf16String::from(&font.typeface().facts().family))
                    .unwrap_or_default(),
                font_size: ak::Utf16String::from_utf8(&ak::float_format::format_f64(font_values.font_size.to_double())),
                font_weight: ak::Utf16String::from_utf8(&ak::float_format::format_f64(font_values.font_weight)),
                font_style,
                color: ak::Utf16String::from_utf8(&color_without_alpha(style.current_color())),
                background_color: if background_color >> 24 == 0 {
                    ak::Utf16String::default()
                } else {
                    ak::Utf16String::from_utf8(&color_without_alpha(background_color))
                },
                text_decoration: ak::Utf16String::from_utf8(&decoration),
            }
        };
        Some((text_style, font))
    }

    fn text_control_start_caret(
        &self,
        row: &TextRow,
        position: CaretPosition,
    ) -> Option<(CssPixelRect, AccessibilityRect)> {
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
            Some((caret.rect.on_page(), AccessibilityRect::of(viewport_rect)))
        })
    }

    fn text_control_geometry(
        &mut self,
        control: NodeRef,
        kept: Option<&DocumentAccessibility>,
        bounds: AccessibilityRect,
        origin: &mut (i32, i32),
        geometry: &mut Option<Rc<PackedTextGeometry>>,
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
            let empty_line = TextGeometry {
                character_offsets: Vec::new(),
                line_break_character_offsets: vec![0],
                line_tops: vec![0],
                line_heights: vec![viewport.height],
                line_end_x: vec![0],
            };
            *geometry = Some(Rc::new(empty_line.pack()));
            return Some(viewport.height as u64);
        }
        let row = row.as_ref()?;
        let sources = self.text_geometry_sources(row);
        if let Some((kept_geometry, version)) = self.kept_text_geometry(control, kept, sources.as_ref()) {
            *geometry = Some(kept_geometry);
            return Some(version);
        }
        let data = text?.read(self.main_thread).data().to_utf16_string();
        if !self.text_geometry(
            &data.to_utf16(),
            None,
            Some(row),
            TextGeometryTarget::Control(caret),
            geometry,
        ) {
            return None;
        }
        kept?.keep_text_geometry(self.main_thread, control, sources?, geometry.as_ref()?.clone())
    }

    /// Positions are relative to a text leaf's own bounds or a control's first caret. Scrolling a control moves
    /// that caret within the control's box, but leaves the character offsets unchanged. Puts the geometry in `packed`,
    /// and returns true for geometry from rendered lines, which the document can keep.
    fn text_geometry(
        &mut self,
        text: &[u16],
        font: Option<&libgfx_rust::font::FontHandle>,
        row: Option<&TextRow>,
        target: TextGeometryTarget<'_>,
        packed: &mut Option<Rc<PackedTextGeometry>>,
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
                        *bounds = AccessibilityRect::of(own_box);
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
                    geometry.character_offsets.push(gap_position);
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
                        .push((x.unwrap_or_default() as i32, line_top_y));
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
                    geometry.character_offsets.push(rendered_end);
                    character_count += 1;
                }
            }
            *packed = Some(Rc::new(geometry.pack()));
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
                geometry.character_offsets.push((cumulative as i32, 0));
                cumulative += advance(code_point);
            }
            *packed = Some(Rc::new(geometry.pack()));
        }
        false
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

    /// Computes the fields of an element of the tree, which a record keeps, and answers its bounds.
    fn element_fields(
        &mut self,
        element: NodeRef,
        kept: Option<&DocumentAccessibility>,
        fields: &mut KeptNodeData,
    ) -> AccessibilityRect {
        // NB: role_or_default() already applies the presentational-role conflict rules: a none/presentation role on an
        //     element that's focusable or carries a global ARIA attribute is ignored, and the implicit role comes back
        //     in its place, as Blink/WebKit/Gecko do in AXObject::DetermineAriaRole() /
        //     AccessibilityNodeObject::determineAriaRoleAttribute() / nsAccessibilityService::CreateAccessible() before
        //     they fall back to the element's own implicit role.
        let role = role_or_default(self.main_thread, element);
        fields.has_click_listener = has_event_listener_of_type_in(element.into(), &[ak::fly_string_raw!("click")]);
        fields.role = match role {
            Some(role) if !is_abstract_role(role) => Some(role_name(role)),
            _ if is_frame_element(element) => Some("iframe"),
            _ => None,
        };
        if let Some(style) = as_element(self.main_thread, element).installed_style() {
            fields.display =
                ak::Utf16FlyString::from_utf16_string(&display_to_string(style.computed_values().display()));
        }

        // NB: While an assistive technology consumes the tree, it's rebuilt after every change to the page, so each
        //     element's name and description are kept from one build to the next until a change could alter them.
        let text = kept
            .and_then(|kept| kept.text(self.main_thread, element))
            .unwrap_or_else(|| {
                let mut sources = TextSources::default();
                let text = accessible_text(self.main_thread, element, &mut sources);
                if let Some(kept) = kept {
                    kept.keep_text(self.main_thread, element, text.clone(), sources);
                }
                text
            });
        fields.set_name_and_description(text);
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
            fields.details().live = Some(live);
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
            self.table_fields(element, fields);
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
                    fields.details().value = value;
                }
            }
            Some(INPUT_TYPE_STATE_PASSWORD) => {
                fields.is_password = true;
                let value = relevant_value(self.main_thread, element);
                let password = value.to_utf16();
                let length = password_mask_offset(&password, password.len());
                if length > 0 {
                    fields.details().value = ak::Utf16String::from_utf8(&"\u{25CF}".repeat(length));
                }
            }
            Some(_) => {}
            None if element.class_id() == NodeClassId::HTMLTextAreaElement => {
                let value = html_text_area_element::api_value(element);
                if !value.is_empty() {
                    fields.details().value = value;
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
            fields.details().keybinding = accesskey;
        }

        if matches!(
            element.class_id(),
            NodeClassId::HTMLAnchorElement | NodeClassId::HTMLAreaElement
        ) {
            let url = hyperlink::href(self.main_thread, element);
            if !url.is_empty() {
                fields.details().url = url;
            }
        }

        if element.class_id() == NodeClassId::HTMLHtmlElement
            && let Some(language) =
                attribute_value(self.main_thread, element, ak::fly_string_raw!("lang")).filter(|lang| !lang.is_empty())
        {
            fields.details().language = language;
        }

        bounds
    }

    /// The state that the ARIA attribute `name` of `element` gives: "true", "false" or "mixed", as a checked or pressed
    /// state.
    fn tristate(&self, element: NodeRef, name: usize) -> Option<u8> {
        let value = attribute(as_element(self.main_thread, element), name)?;
        [
            ("true", CHECKED_STATE_CHECKED),
            ("false", CHECKED_STATE_UNCHECKED),
            ("mixed", CHECKED_STATE_MIXED),
        ]
        .into_iter()
        .find(|&(text, _)| units_equal_ascii(value.units(), text))
        .map(|(_, state)| state)
    }

    fn table_fields(&mut self, table: NodeRef, fields: &mut KeptNodeData) {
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
                    if qualified_name.is_some_and(|name| name.eq_ignore_ascii_case("caption")) {
                        details.table_caption_id = unique_id(main_thread, child);
                        break;
                    }
                }
            }

            if let Some(summary) = attribute_value(main_thread, table, ak::fly_string_raw!("summary")) {
                details.table_summary = summary;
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
                        .is_some_and(|core| core.qualified_name().as_string().units().eq_ignore_ascii_case("th"));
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

/// The name and description that the accessibility tree reports for `element`. Notes in `sources` what they depend on.
pub(crate) fn accessible_text(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    sources: &mut TextSources,
) -> AccessibleText {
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
                (name, name_used_title) = accessible_name_with_sources(main_thread, element, sources);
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
            (name, name_used_title) = accessible_name_with_sources(main_thread, element, sources);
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
    let description = accessible_description(main_thread, element, name_used_title, sources);
    AccessibleText { name, description }
}

/// Whether the tree has a node for `element`. Brings layout up to date.
pub(super) fn includes_element(main_thread: &mut MayRunScript<'_>, element: NodeRef) -> bool {
    let document = element.document();
    update_layout(main_thread, document, UpdateLayoutReason::InspectAccessibilityTree);
    let mut build = Build::new(main_thread, document);
    let mut current = element;
    if let Some(group) = current.parent()
        && group.class_id() == NodeClassId::HTMLOptGroupElement
        && group
            .parent()
            .is_some_and(|parent| parent.class_id() == NodeClassId::HTMLSelectElement)
    {
        if !build.includes_select_child(group, current) {
            return false;
        }
        current = group;
    }
    if let Some(select) = current.parent()
        && select.class_id() == NodeClassId::HTMLSelectElement
    {
        if !build.includes_select_child(select, current) {
            return false;
        }
        current = select;
    }
    if !build.include_in_accessibility_tree(current) {
        return false;
    }
    while let Some(parent) = flat_tree_parent(current) {
        if parent == document {
            return true;
        }
        if !build.can_expose_children(parent) {
            return false;
        }
        current = parent;
    }
    false
}

/// The accessibility tree of `document` as JSON.
pub(crate) fn tree_as_json(main_thread: &mut MayRunScript<'_>, document: NodeRef) -> ak::Utf16String {
    let json = with_rooted_nodes(main_thread, |main_thread, nodes| {
        with_rooted_nodes(main_thread, |main_thread, stack| {
            let mut build = Build::new(main_thread, document);
            let shape = build.build_tree(nodes, stack);
            build.tree_as_json(nodes, &shape)
        })
    });
    ak::Utf16String::from_utf16(&json)
}

/// Whether a build reuses what the document keeps of earlier builds, and keeps what it computes, while an assistive
/// technology consumes the tree. A test compares the two.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KeptDataUse {
    WhileConsumed,
    Bypassed,
}

/// Hands `receive` the data of each node of the accessibility tree of `document`, see Build::tree_as_node_data().
fn build_node_data(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    kept_data_use: KeptDataUse,
    receive: &mut dyn FnMut(NodeData, u64, Option<u64>),
) {
    let kept = (kept_data_use == KeptDataUse::WhileConsumed && is_consumed(document))
        .then(|| document.document_core().accessibility().ensure());
    with_rooted_nodes(main_thread, |main_thread, nodes| {
        with_rooted_nodes(main_thread, |main_thread, stack| {
            let mut build = Build::new(main_thread, document);
            let shape = build.build_tree(nodes, stack);
            build.tree_as_node_data(nodes, &shape, kept, receive);
        });
    });
}

/// The data of each node of the accessibility tree of `document`, each before its subtree, and its children in order.
pub(crate) fn node_data_of_tree(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    kept_data_use: KeptDataUse,
) -> Vec<NodeData> {
    let mut nodes = Vec::new();
    build_node_data(main_thread, document, kept_data_use, &mut |data, _, _| nodes.push(data));
    nodes
}

/// What changed in an accessibility tree since the last build that a tracker noted.
pub(crate) struct TreeChange {
    pub(crate) is_whole_tree: bool,
    pub(crate) removed_ids: Vec<i64>,
}

/// Builds the accessibility tree of `document`, and hands `receive` every node whose data changed since the last build
/// that `tracker` noted, in tree order: the whole tree when asked to, and for the first build it notes.
pub(crate) fn build_tree_change(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    tracker: &mut ChangeTracker,
    whole_tree: bool,
    receive: &mut dyn FnMut(NodeData),
) -> TreeChange {
    let is_whole_tree = tracker.begin(whole_tree);
    build_node_data(
        main_thread,
        document,
        KeptDataUse::WhileConsumed,
        &mut |data, record_version, geometry_version| {
            if tracker.note(&data, record_version, geometry_version) == NodeChange::Changed {
                receive(data);
            }
        },
    );
    TreeChange {
        is_whole_tree,
        removed_ids: tracker.end(),
    }
}

/// The accessibility tree of `document` as JSON, as the raw word of a reference to a string that passes to the caller.
#[unsafe(no_mangle)]
pub extern "C" fn rust_accessibility_tree_as_json(document: EntryNode<'_>) -> usize {
    let (mut main_thread, document) = document.enter_to_run_script();
    tree_as_json(&mut main_thread, document).into_raw()
}

/// Has `append` add each node of the accessibility tree of `document` to `list`, in tree order.
///
/// # Safety
///
/// The document must be live, with its layout up to date, `append` callable with `list`, and the call must be made on
/// the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_accessibility_tree_build_node_data(
    document: EntryNode<'_>,
    list: *mut c_void,
    append: unsafe extern "C" fn(list: *mut c_void, node: &AccessibilityNodeFields<'_>),
) {
    let (mut main_thread, document) = document.enter_to_run_script();
    // SAFETY: Guaranteed by the caller.
    let mut list = unsafe { NodeDataList::new(list, append) };
    build_node_data(
        &mut main_thread,
        document,
        KeptDataUse::WhileConsumed,
        &mut |data, _, _| list.append(&data),
    );
}

/// Has `append` add each node of the accessibility tree of `document` whose data changed since the last call to `list`,
/// in tree order, and then `append_removed_ids` the IDs of the nodes that are gone. Answers whether the change is the
/// whole tree, as for the first call, and where `whole_tree` asks for it.
///
/// # Safety
///
/// The document must be live, with its layout up to date, `append` and `append_removed_ids` callable with `list`, and
/// the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_accessibility_tree_build_change(
    document: EntryNode<'_>,
    whole_tree: bool,
    list: *mut c_void,
    append: unsafe extern "C" fn(list: *mut c_void, node: &AccessibilityNodeFields<'_>),
    append_removed_ids: unsafe extern "C" fn(list: *mut c_void, ids: ak::Span<'_, i64>),
) -> bool {
    let (mut main_thread, document) = document.enter_to_run_script();
    // SAFETY: Guaranteed by the caller.
    let mut nodes = unsafe { NodeDataList::new(list, append) };
    let tracker = &document.document_core().accessibility().ensure().change_tracker;
    let change = build_tree_change(
        &mut main_thread,
        document,
        &mut tracker.borrow_mut(),
        whole_tree,
        &mut |data| nodes.append(&data),
    );
    // SAFETY: Guaranteed by the caller.
    unsafe { append_removed_ids(list, ak::Span::new(&change.removed_ids)) };
    change.is_whole_tree
}
