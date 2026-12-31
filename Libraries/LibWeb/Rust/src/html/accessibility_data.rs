/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the accessibility tree says of a node, see accessibility_tree.rs, and how C++ takes it over, to send it to the
//! platform accessibility bridges as a WebView::AccessibilityNodeData, the IPC type.

use core::ffi::c_void;
use std::collections::HashMap;
use std::rc::Rc;

use ak::{Utf16FlyString, Utf16String};

use crate::html::document_accessibility::AccessibleText;

/// An integer rect, as Gfx::IntRect has it.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AccessibilityRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

pub const CHECKED_STATE_NOT_APPLICABLE: u8 = 0;
pub const CHECKED_STATE_UNCHECKED: u8 = 1;
pub const CHECKED_STATE_CHECKED: u8 = 2;
pub const CHECKED_STATE_MIXED: u8 = 3;

pub const EXPANDED_STATE_NOT_APPLICABLE: u8 = 0;
pub const EXPANDED_STATE_COLLAPSED: u8 = 1;
pub const EXPANDED_STATE_EXPANDED: u8 = 2;

pub const PRESSED_STATE_NOT_APPLICABLE: u8 = 0;
pub const PRESSED_STATE_NOT_PRESSED: u8 = 1;
pub const PRESSED_STATE_PRESSED: u8 = 2;
pub const PRESSED_STATE_MIXED: u8 = 3;

/// What some elements' nodes hold beyond the fields every node has, see WebView::AccessibilityNodeDetails.
#[derive(Clone, PartialEq)]
pub(crate) struct NodeDetails {
    pub(crate) description: Utf16String,
    pub(crate) value: Utf16String,
    pub(crate) url: Utf16String,
    pub(crate) language: Utf16String,
    pub(crate) live: Option<&'static str>,
    pub(crate) keybinding: Utf16String,
    pub(crate) table_summary: Utf16String,
    pub(crate) column_span: i32,
    pub(crate) row_span: i32,
    pub(crate) cell_column_index: i32,
    pub(crate) table_row_index: i32,
    pub(crate) table_row_count: i32,
    pub(crate) table_column_count: i32,
    pub(crate) table_caption_id: i64,
    pub(crate) column_header_ids: Vec<i64>,
    pub(crate) row_header_ids: Vec<i64>,
    pub(crate) value_numeric: Option<f64>,
    pub(crate) value_minimum: Option<f64>,
    pub(crate) value_maximum: Option<f64>,
    pub(crate) value_step: Option<f64>,
}

impl Default for NodeDetails {
    fn default() -> Self {
        Self {
            description: Utf16String::default(),
            value: Utf16String::default(),
            url: Utf16String::default(),
            language: Utf16String::default(),
            live: None,
            keybinding: Utf16String::default(),
            table_summary: Utf16String::default(),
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

/// The text formatting of a text leaf, see WebView::AccessibilityTextStyle. Many text leaves have the same, so they
/// share one.
#[derive(PartialEq, Eq, Hash)]
pub(crate) struct TextStyle {
    pub(crate) font_family: Utf16String,
    pub(crate) font_size: Utf16String,
    pub(crate) font_weight: Utf16String,
    pub(crate) font_style: &'static str,
    pub(crate) color: Utf16String,
    pub(crate) background_color: Utf16String,
    pub(crate) text_decoration: Utf16String,
}

const TEXT_GEOMETRY_HEADER_SIZE: usize = 2;

/// Where each character of a text leaf or control renders, see WebView::AccessibilityTextGeometry.
#[derive(PartialEq)]
pub(crate) struct PackedTextGeometry {
    /// OPTIMIZATION: Most text leaves are a few words on one line, so all of it is in one allocation: the line count,
    ///               whether every character's y follows (1) or each character's y is the top of its line (0), then
    ///               each line's start, top and height, then each character's x, then, when they follow, each
    ///               character's y.
    data: Box<[i32]>,
    line_end_x: Box<[i32]>,
}

/// The geometry of the characters and lines of a text leaf or control. `character_offsets` holds the x and the y of
/// each character, from the top left of the node's bounds.
#[derive(Default)]
pub(crate) struct TextGeometry {
    pub(crate) character_offsets: Vec<(i32, i32)>,
    pub(crate) line_break_character_offsets: Vec<i32>,
    pub(crate) line_tops: Vec<i32>,
    pub(crate) line_heights: Vec<i32>,
    pub(crate) line_end_x: Vec<i32>,
}

/// The line that the character at `index` is on: the last one that starts at or before it.
fn line_of(line_starts: &[i32], index: usize) -> usize {
    line_starts
        .partition_point(|&start| i64::from(start) <= index as i64)
        .saturating_sub(1)
}

impl TextGeometry {
    pub(crate) fn pack(self) -> PackedTextGeometry {
        let line_starts = &self.line_break_character_offsets;
        assert!(self.line_tops.len() == line_starts.len() && self.line_heights.len() == line_starts.len());
        let has_character_y = self
            .character_offsets
            .iter()
            .enumerate()
            .any(|(index, &(_, y))| self.line_tops.get(line_of(line_starts, index)) != Some(&y));
        let coordinates = if has_character_y { 2 } else { 1 };
        let mut data = Vec::with_capacity(
            TEXT_GEOMETRY_HEADER_SIZE + 3 * line_starts.len() + coordinates * self.character_offsets.len(),
        );
        data.extend([line_starts.len() as i32, i32::from(has_character_y)]);
        data.extend_from_slice(line_starts);
        data.extend_from_slice(&self.line_tops);
        data.extend_from_slice(&self.line_heights);
        data.extend(self.character_offsets.iter().map(|&(x, _)| x));
        if has_character_y {
            data.extend(self.character_offsets.iter().map(|&(_, y)| y));
        }
        PackedTextGeometry {
            data: data.into(),
            line_end_x: self.line_end_x.into(),
        }
    }
}

impl PackedTextGeometry {
    fn lines(&self, section: usize) -> &[i32] {
        let line_count = self.data[0] as usize;
        &self.data[TEXT_GEOMETRY_HEADER_SIZE + section * line_count..][..line_count]
    }

    pub(crate) fn line_break_character_offsets(&self) -> &[i32] {
        self.lines(0)
    }

    pub(crate) fn line_heights(&self) -> &[i32] {
        self.lines(2)
    }

    /// The position where each character starts.
    pub(crate) fn character_offsets(&self) -> impl Iterator<Item = (i32, i32)> + '_ {
        let line_count = self.data[0] as usize;
        let characters = &self.data[TEXT_GEOMETRY_HEADER_SIZE + 3 * line_count..];
        let (x, y) = if self.data[1] == 0 {
            (characters, None)
        } else {
            let (x, y) = characters.split_at(characters.len() / 2);
            (x, Some(y))
        };
        x.iter().enumerate().map(move |(index, &x)| match y {
            Some(y) => (x, y[index]),
            None => {
                let line = line_of(self.line_break_character_offsets(), index);
                (x, self.lines(1).get(line).copied().unwrap_or(0))
            }
        })
    }
}

/// The fields of a node's data that stay the same from one build to the next until a change to the node or its style
/// could alter them, which its document keeps as its record, see document_accessibility.rs.
#[derive(Clone, Default, PartialEq)]
pub(crate) struct KeptNodeData {
    pub(crate) role: Option<&'static str>,
    pub(crate) name: Utf16String,
    /// An element's computed display, as getComputedStyle() serializes it. Empty for a text leaf.
    pub(crate) display: Utf16FlyString,
    pub(crate) details: Option<Rc<NodeDetails>>,
    /// The formatting of a text leaf.
    pub(crate) text_style: Option<Rc<TextStyle>>,
    pub(crate) heading_level: i32,
    /// aria-level on a treeitem, row or listitem: its depth.
    pub(crate) hierarchical_level: i32,
    pub(crate) checked_state: u8,
    pub(crate) expanded_state: u8,
    pub(crate) pressed_state: u8,
    pub(crate) is_disabled: bool,
    pub(crate) has_click_listener: bool,
    pub(crate) is_selected: bool,
    pub(crate) is_editable: bool,
    pub(crate) is_multi_line: bool,
    pub(crate) is_password: bool,
    pub(crate) is_read_only: bool,
    pub(crate) is_required: bool,
    pub(crate) is_invalid: bool,
    pub(crate) is_multi_selectable: bool,
}

// OPTIMIZATION: A document keeps one of these for every node of the tree.
const _: () = assert!(size_of::<KeptNodeData>() <= 72);

impl KeptNodeData {
    pub(crate) fn details(&mut self) -> &mut NodeDetails {
        Rc::make_mut(self.details.get_or_insert_with(Rc::default))
    }

    pub(crate) fn set_name_and_description(&mut self, text: AccessibleText) {
        self.name = text.name;
        if !text.description.is_empty() {
            self.details().description = text.description;
        }
    }
}

/// The selection of a text control, as offsets in UTF-16 code units, and where its first caret is, from the top left of
/// the control's bounds.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct TextControlSelection {
    pub(crate) start_utf16: u32,
    pub(crate) end_utf16: u32,
    pub(crate) origin: (i32, i32),
}

/// What the accessibility tree says of a node.
#[derive(Clone, PartialEq)]
pub(crate) struct NodeData {
    pub(crate) id: i64,
    pub(crate) parent_id: i64,
    pub(crate) child_ids: Vec<i64>,
    pub(crate) kept: KeptNodeData,
    /// The node's box, relative to the nearest ancestor that has bounds, see WebView::AccessibilityNodeData.
    pub(crate) bounds: AccessibilityRect,
    pub(crate) is_focused: bool,
    pub(crate) caret_offset: i32,
    pub(crate) selection_start: i32,
    pub(crate) selection_end: i32,
    pub(crate) text_control_selection: Option<TextControlSelection>,
    pub(crate) text_geometry: Option<Rc<PackedTextGeometry>>,
}

impl NodeData {
    pub(crate) fn new(id: i64) -> Self {
        Self {
            id,
            parent_id: -1,
            child_ids: Vec::new(),
            kept: KeptNodeData::default(),
            bounds: AccessibilityRect::default(),
            is_focused: false,
            caret_offset: -1,
            selection_start: -1,
            selection_end: -1,
            text_control_selection: None,
            text_geometry: None,
        }
    }
}

/// The details of a node, as C++ takes them over. The strings are raw words of strings that are lent for the call.
#[repr(C)]
pub struct AccessibilityDetailsFields<'a> {
    pub description: usize,
    pub value: usize,
    pub url: usize,
    pub language: usize,
    pub live: ak::Span<'a, u8>,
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
    pub value_numeric: Option<&'a f64>,
    pub value_minimum: Option<&'a f64>,
    pub value_maximum: Option<&'a f64>,
    pub value_step: Option<&'a f64>,
}

/// The text formatting of a text leaf, as C++ takes it over, see AccessibilityDetailsFields.
#[repr(C)]
pub struct AccessibilityTextStyleFields<'a> {
    pub font_family: usize,
    pub font_size: usize,
    pub font_weight: usize,
    pub font_style: ak::Span<'a, u8>,
    pub color: usize,
    pub background_color: usize,
    pub text_decoration: usize,
}

/// The index of the text style of a node that has none.
pub const ACCESSIBILITY_TEXT_STYLE_NONE: u32 = u32::MAX;

/// The data of a node, as C++ takes it over, see AccessibilityDetailsFields.
#[repr(C)]
pub struct AccessibilityNodeFields<'a> {
    pub id: i64,
    pub parent_id: i64,
    pub child_ids: ak::Span<'a, i64>,
    pub role: ak::Span<'a, u8>,
    pub name: usize,
    pub display: usize,
    pub bounds: AccessibilityRect,
    pub heading_level: i32,
    pub hierarchical_level: i32,
    pub caret_offset: i32,
    pub selection_start: i32,
    pub selection_end: i32,
    pub checked_state: u8,
    pub expanded_state: u8,
    pub pressed_state: u8,
    pub is_focused: bool,
    pub is_disabled: bool,
    pub has_click_listener: bool,
    pub is_selected: bool,
    pub is_editable: bool,
    pub is_multi_line: bool,
    pub is_password: bool,
    pub is_read_only: bool,
    pub is_required: bool,
    pub is_invalid: bool,
    pub is_multi_selectable: bool,
    pub has_text_control_selection: bool,
    pub text_control_start_utf16: u32,
    pub text_control_end_utf16: u32,
    pub text_control_origin_x: i32,
    pub text_control_origin_y: i32,
    pub details: Option<&'a AccessibilityDetailsFields<'a>>,
    /// The index of the node's text style among those of the nodes handed over, or ACCESSIBILITY_TEXT_STYLE_NONE.
    pub text_style_index: u32,
    /// The text style, for the first node handed over that has it.
    pub new_text_style: Option<&'a AccessibilityTextStyleFields<'a>>,
    /// See WebView::AccessibilityTextGeometry.
    pub text_geometry: ak::Span<'a, i32>,
    pub text_geometry_line_end_x: ak::Span<'a, i32>,
}

/// The C++ list that nodes are handed over to.
///
/// Only a ScriptHook can run script, or update style or layout.
pub(crate) struct NodeDataList {
    list: *mut c_void,
    append: unsafe extern "C" fn(list: *mut c_void, node: &AccessibilityNodeFields<'_>),
    /// The text styles handed over, which are kept alive so that no other takes the place of one.
    text_styles: Vec<Rc<TextStyle>>,
    text_style_indices: HashMap<*const TextStyle, u32>,
}

impl NodeDataList {
    /// # Safety
    ///
    /// `append` must be callable with `list` for as long as this lives.
    pub(crate) unsafe fn new(
        list: *mut c_void,
        append: unsafe extern "C" fn(list: *mut c_void, node: &AccessibilityNodeFields<'_>),
    ) -> Self {
        Self {
            list,
            append,
            text_styles: Vec::new(),
            text_style_indices: HashMap::new(),
        }
    }

    pub(crate) fn append(&mut self, node: &NodeData) {
        let kept = &node.kept;
        let details = kept.details.as_deref().map(|details| AccessibilityDetailsFields {
            description: details.description.raw_identity(),
            value: details.value.raw_identity(),
            url: details.url.raw_identity(),
            language: details.language.raw_identity(),
            live: ak::Span::new(details.live.unwrap_or_default().as_bytes()),
            keybinding: details.keybinding.raw_identity(),
            table_summary: details.table_summary.raw_identity(),
            column_span: details.column_span,
            row_span: details.row_span,
            cell_column_index: details.cell_column_index,
            table_row_index: details.table_row_index,
            table_row_count: details.table_row_count,
            table_column_count: details.table_column_count,
            table_caption_id: details.table_caption_id,
            column_header_ids: ak::Span::new(&details.column_header_ids),
            row_header_ids: ak::Span::new(&details.row_header_ids),
            value_numeric: details.value_numeric.as_ref(),
            value_minimum: details.value_minimum.as_ref(),
            value_maximum: details.value_maximum.as_ref(),
            value_step: details.value_step.as_ref(),
        });
        let mut text_style_index = ACCESSIBILITY_TEXT_STYLE_NONE;
        let mut new_text_style = None;
        if let Some(style) = &kept.text_style {
            let next_index = self.text_styles.len() as u32;
            text_style_index = *self.text_style_indices.entry(Rc::as_ptr(style)).or_insert(next_index);
            if text_style_index == next_index {
                self.text_styles.push(style.clone());
                new_text_style = Some(AccessibilityTextStyleFields {
                    font_family: style.font_family.raw_identity(),
                    font_size: style.font_size.raw_identity(),
                    font_weight: style.font_weight.raw_identity(),
                    font_style: ak::Span::new(style.font_style.as_bytes()),
                    color: style.color.raw_identity(),
                    background_color: style.background_color.raw_identity(),
                    text_decoration: style.text_decoration.raw_identity(),
                });
            }
        }
        let (geometry, line_end_x): (&[i32], &[i32]) = node
            .text_geometry
            .as_deref()
            .map_or((&[], &[]), |geometry| (&geometry.data, &geometry.line_end_x));
        let selection = node.text_control_selection;
        let origin = selection.map_or((0, 0), |selection| selection.origin);
        let fields = AccessibilityNodeFields {
            id: node.id,
            parent_id: node.parent_id,
            child_ids: ak::Span::new(&node.child_ids),
            role: ak::Span::new(kept.role.unwrap_or_default().as_bytes()),
            name: kept.name.raw_identity(),
            display: kept.display.raw_identity(),
            bounds: node.bounds,
            heading_level: kept.heading_level,
            hierarchical_level: kept.hierarchical_level,
            caret_offset: node.caret_offset,
            selection_start: node.selection_start,
            selection_end: node.selection_end,
            checked_state: kept.checked_state,
            expanded_state: kept.expanded_state,
            pressed_state: kept.pressed_state,
            is_focused: node.is_focused,
            is_disabled: kept.is_disabled,
            has_click_listener: kept.has_click_listener,
            is_selected: kept.is_selected,
            is_editable: kept.is_editable,
            is_multi_line: kept.is_multi_line,
            is_password: kept.is_password,
            is_read_only: kept.is_read_only,
            is_required: kept.is_required,
            is_invalid: kept.is_invalid,
            is_multi_selectable: kept.is_multi_selectable,
            has_text_control_selection: selection.is_some(),
            text_control_start_utf16: selection.map_or(0, |selection| selection.start_utf16),
            text_control_end_utf16: selection.map_or(0, |selection| selection.end_utf16),
            text_control_origin_x: origin.0,
            text_control_origin_y: origin.1,
            details: details.as_ref(),
            text_style_index,
            new_text_style: new_text_style.as_ref(),
            text_geometry: ak::Span::new(geometry),
            text_geometry_line_end_x: ak::Span::new(line_end_x),
        };
        // SAFETY: Guaranteed by the caller of new(), and the fields borrow from the node, which outlives the call.
        unsafe { (self.append)(self.list, &fields) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn geometry(character_offsets: Vec<(i32, i32)>, line_starts: Vec<i32>, line_tops: Vec<i32>) -> TextGeometry {
        TextGeometry {
            line_heights: vec![10; line_starts.len()],
            character_offsets,
            line_break_character_offsets: line_starts,
            line_tops,
            line_end_x: Vec::new(),
        }
    }

    #[test]
    fn characters_at_the_tops_of_their_lines_keep_no_y() {
        let offsets = vec![(0, 0), (5, 0), (0, 12), (7, 12)];
        let packed = geometry(offsets.clone(), vec![0, 2], vec![0, 12]).pack();
        assert_eq!(packed.data.len(), TEXT_GEOMETRY_HEADER_SIZE + 6 + 4);
        assert_eq!(packed.line_break_character_offsets(), [0, 2]);
        assert_eq!(packed.line_heights(), [10, 10]);
        assert!(packed.character_offsets().eq(offsets));
    }

    #[test]
    fn a_character_off_the_top_of_its_line_keeps_every_y() {
        let offsets = vec![(0, 3), (5, 0), (0, 12)];
        let packed = geometry(offsets.clone(), vec![0, 2], vec![0, 12]).pack();
        assert_eq!(packed.data.len(), TEXT_GEOMETRY_HEADER_SIZE + 6 + 6);
        assert!(packed.character_offsets().eq(offsets));
    }

    #[test]
    fn geometry_without_lines_or_characters() {
        let packed = TextGeometry::default().pack();
        assert!(packed.line_break_character_offsets().is_empty());
        assert_eq!(packed.character_offsets().count(), 0);
        let offsets = vec![(1, 2)];
        let packed = geometry(offsets.clone(), Vec::new(), Vec::new()).pack();
        assert!(packed.character_offsets().eq(offsets));
    }
}
