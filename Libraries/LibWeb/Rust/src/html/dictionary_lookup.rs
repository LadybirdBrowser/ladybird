/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The text that the user looks up in the dictionary of the system, and how the page shows it.

use ak::Utf16String;

use crate::dom::cssom_view::range_bounding_client_rect;
use crate::dom::element::as_element;
use crate::dom::entry_node::EntryNode;
use crate::dom::node_ref::{NodeRef, RawNullableNodeRef};
use crate::dom::range::{RangeCell, range_boundary_points};
use crate::editing::clipboard::{selected_text, serialize_as_plain_text_for_clipboard};
use crate::html::focus::active_element;
use crate::selection::core::selection_range_of;
use crate::stage::MainThread;

#[repr(C)]
pub struct FfiDictionaryText {
    /// The raw word of the text, which the caller takes, or 0 where there is none to look up.
    pub text: usize,
    pub font: FfiDictionaryFont,
    /// Where the baseline of the text starts in the layout viewport of the document it shows in, if it shows in a box.
    pub has_baseline_origin: bool,
    pub baseline_x: f64,
    pub baseline_y: f64,
}

/// The font that the text shows in, for the browser to draw the same text over the page.
#[repr(C)]
pub struct FfiDictionaryFont {
    /// The raw word of a string that the caller takes, or 0 where there is no font.
    pub family: usize,
    pub pixel_size: f32,
    pub ascent: f32,
    /// The value of the font's `opsz` axis, or NaN for a font that sets none.
    pub optical_size: f32,
    pub weight: u16,
    pub slope: u8,
}

const NO_FONT: FfiDictionaryFont = FfiDictionaryFont {
    family: 0,
    pixel_size: 0.0,
    ascent: 0.0,
    optical_size: f32::NAN,
    weight: 0,
    slope: 0,
};

/// The text of `range`, or what is selected in `document` where no range is given. Sets `shown_in` to the node that the
/// text shows in, or null.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_dictionary_text(
    document: EntryNode<'_>,
    range: Option<&RangeCell>,
    shown_in: &mut RawNullableNodeRef,
) -> FfiDictionaryText {
    *shown_in = None.into();
    let (mut main_thread, document) = document.enter_to_run_script();
    let text = match range {
        Some(range) => {
            let ((start, start_offset), (end, end_offset)) = range_boundary_points(&main_thread, range);
            let (start, end) = ((NodeRef::from(start), start_offset), (NodeRef::from(end), end_offset));
            Utf16String::from_utf16(&serialize_as_plain_text_for_clipboard(&mut main_thread, start, end))
        }
        None => selected_text(&mut main_thread, document),
    };
    let mut result = FfiDictionaryText {
        text: 0,
        font: NO_FONT,
        has_baseline_origin: false,
        baseline_x: 0.0,
        baseline_y: 0.0,
    };
    if text.is_empty() {
        return result;
    }
    result.text = text.into_raw();

    // SAFETY: The selection keeps its range alive, and nothing below runs script.
    let range = range.or_else(|| selection_range_of(document).map(|range| unsafe { range.as_ref() }));
    // NB: Computing the range's rect can update the style that the font is read from below.
    let rect = range.map(|range| range_bounding_client_rect(&mut main_thread, range));
    let node = range.map_or_else(
        || active_element(document),
        |range| Some(range_boundary_points(&main_thread, range).0.0.into()),
    );
    *shown_in = node.into();
    if let Some(node) = node {
        result.font = shown_font(&main_thread, node);
    }
    if let Some(rect) = rect
        && rect.width > 0.0
        && rect.height > 0.0
    {
        result.has_baseline_origin = true;
        result.baseline_x = rect.x;
        result.baseline_y = rect.y + f64::from(result.font.ascent);
    }
    result
}

/// The first available font, as the document sees the cascade now, of the closest element with a style from `node` up.
/// Loads no face.
/// https://drafts.csswg.org/css-fonts/#first-available-font
fn shown_font(main_thread: &MainThread<'_>, node: NodeRef) -> FfiDictionaryFont {
    let style = core::iter::successors(Some(node), |node| node.parent_or_shadow_host())
        .filter(|node| node.is_element())
        .find_map(|element| as_element(main_thread, element).installed_style());
    let Some(style) = style else {
        return NO_FONT;
    };
    let values = style.computed_values();
    let fonts = values.font().frozen_font_list.list();
    let font = fonts
        .expect("the style of a document has fonts")
        .live_first_available_font();
    let facts = font.facts();
    let axes = facts.request.variations.as_slice();
    FfiDictionaryFont {
        family: Utf16String::from(&font.typeface().facts().family).into_raw(),
        pixel_size: facts.pixel_size,
        ascent: facts.metrics.ascent,
        optical_size: axes
            .iter()
            .find(|axis| axis.tag == *b"opsz")
            .map_or(f32::NAN, |axis| axis.value),
        weight: facts.style.weight,
        slope: facts.style.slope,
    }
}
