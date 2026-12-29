/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGTextContentElement that are implemented in Rust,
//! https://svgwg.org/svg2-draft/text.html#InterfaceSVGTextContentElement

use libweb_rust::dom::svg_graphics_element::{
    FfiSvgTextCharacterCell as CharacterCell, svg_text_content_element_character_cells,
};

use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{Ref, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};
use crate::geometry::dictionaries::DOMPointInit;
use crate::geometry::dom_point::DOMPoint;
use crate::geometry::dom_rect::DOMRect;
use crate::svg::svg_animated_enumeration::{Keyword, SVGAnimatedEnumeration};
use crate::svg::svg_animated_length::SVGAnimatedLength;
use crate::svg::svg_length::{Directionality, LengthValue};

/// https://svgwg.org/svg2-draft/text.html#__svg__SVGTextContentElement__LENGTHADJUST_SPACING
const LENGTHADJUST_SPACING: u16 = 1;

/// The values of the lengthAdjust attribute, https://svgwg.org/svg2-draft/text.html#TextElementLengthAdjustAttribute
static LENGTH_ADJUST_KEYWORDS: [Keyword; 2] = [
    Keyword::new("spacing", LENGTHADJUST_SPACING),
    Keyword::new("spacingAndGlyphs", 2),
];

/// https://svgwg.org/svg2-draft/text.html#__svg__SVGTextContentElement__textLength
pub(crate) fn text_length(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    // The initial value of the ‘textLength’ content attribute is defined to equal the user-agent's calculated length
    // for the element.
    // FIXME: Use the calculated length of the element as the initial value, rather than 0.
    Ok(SVGAnimatedLength::reflect(
        this,
        "textLength",
        Directionality::Horizontal,
        LengthValue::Number(0.0),
    ))
}

/// https://svgwg.org/svg2-draft/text.html#__svg__SVGTextContentElement__lengthAdjust
pub(crate) fn length_adjust(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedEnumeration>> {
    Ok(SVGAnimatedEnumeration::reflect(
        this,
        "lengthAdjust",
        &LENGTH_ADJUST_KEYWORDS,
        LENGTHADJUST_SPACING,
    ))
}

/// The glyph cell of every addressable character within the element `this`, indexed as the SVG DOM text methods index
/// them.
/// https://svgwg.org/svg2-draft/text.html#TermAddressableCharacter
fn character_cells(this: &DomNode, cx: &BrandedCallContext<'_>) -> Vec<CharacterCell> {
    svg_text_content_element_character_cells(cx, this.cell())
}

fn index_size_error() -> Exception {
    Exception::dom("IndexSizeError", "Character index out of range")
}

/// The cell of the character at index `charnum`, or an IndexSizeError where there is none.
fn cell_at(cells: &[CharacterCell], charnum: u32) -> WebIdlResult<CharacterCell> {
    cells.get(charnum as usize).copied().ok_or_else(index_size_error)
}

// Steps 3 to 5 of getSubStringLength(), for the characters whose index lies in [charnum, charnum + nchars).
// https://svgwg.org/svg2-draft/text.html#__svg__SVGTextContentElement__getSubStringLength
fn sub_string_length(cells: &[CharacterCell], charnum: usize, nchars: usize) -> f32 {
    // 3. Let length be a length in user units, initialized to 0.
    let mut length = 0.0;

    // 4. For each addressable character in the DOM within this element that has an index such that
    //    charnum ≤ index < (charnum + nchars):
    for cell in cells.iter().skip(charnum).take(nchars) {
        //  1. If the character corresponds to a typographic character and it is the first character in document order
        //     to correspond to that typographic character, then:
        if !cell.starts_typographic_character {
            continue;
        }
        //    1. Add the advance of the typographic character to length, adjusted for any font kerning in effect.
        //    2. If the letter-spacing or word-spacing properties contributed space just after the typographic
        //       character, then add that space to length.
        // NB: A cell's width is its typographic character's advance, plus any letter-spacing and word-spacing layout
        //     put just after it.
        length += cell.width;
    }

    // 5. Return length.
    length
}

// https://svgwg.org/svg2-draft/text.html#__svg__SVGTextContentElement__getNumberOfChars
pub(crate) fn get_number_of_chars(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
    // The getNumberOfChars method returns the total number of addressable characters available for rendering within
    // the current element, regardless of whether they will be rendered. When getNumberOfChars() is called, the
    // following steps are run:
    // 1. Let node be the element or node upon which this method was called
    // 2. If node is a DOM text node, return the length of the text content of node, after normalizing whitespace
    //    according to the value of the white-space property on its parent element.
    // 3. If node is an Element:
    //    - If the element is not rendered (e.g., because the display property has the used value none), then return 0;
    //    - Otherwise, set count to 0, and for each child of node:
    //      - Recursively call this algorithm and add the returned value to count.
    //      Return count.
    // 4. For all other node types (e.g., DOM comments), return 0.
    // NB: The cells layout committed are exactly those characters, one cell per code unit of normalized text.
    Ok(i32::try_from(character_cells(this, cx).len()).unwrap_or(i32::MAX))
}

// https://svgwg.org/svg2-draft/text.html#__svg__SVGTextContentElement__getComputedTextLength
pub(crate) fn get_computed_text_length(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<f32> {
    // The getComputedTextLength method is used to compute a "length" for the text within the element. When
    // getComputedTextLength() is called, the following steps are run:
    let cells = character_cells(this, cx);

    // 1. Let count be the value that would be returned if the getNumberOfChars method were called on this element.
    let count = cells.len();

    // 2. Let length be the value that would be returned if the getSubStringLength method were called on this element,
    //    passing 0 and count as arguments.
    // AD-HOC: getSubStringLength(0, 0) throws an IndexSizeError, since an element without characters assigns no index
    //         at all. An element without text has a length of 0 instead, so the characters are summed directly.
    let length = sub_string_length(&cells, 0, count);

    // 3. Return length.
    Ok(length)
}

// https://svgwg.org/svg2-draft/text.html#__svg__SVGTextContentElement__getSubStringLength
pub(crate) fn get_sub_string_length(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    charnum: u32,
    nchars: u32,
) -> WebIdlResult<f32> {
    // The getSubStringLength method is used to compute the formatted text advance distance for a substring of text
    // within the element. When getSubStringLength(charnum, nchars) is called, the following steps are run:

    // 1. Assign an index to each addressable character in the DOM within this element, where the first character has
    //    index 0.
    let cells = character_cells(this, cx);

    // 2. If charnum is greater than the highest index assigned to a character or if nchars is negative, then throw an
    //    IndexSizeError.
    // NB: nchars is an unsigned long, so it's never negative.
    if charnum as usize >= cells.len() {
        return Err(index_size_error());
    }

    // 3. to 5.
    Ok(sub_string_length(&cells, charnum as usize, nchars as usize))
}

// https://svgwg.org/svg2-draft/text.html#__svg__SVGTextContentElement__getStartPositionOfChar
pub(crate) fn get_start_position_of_char(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    charnum: u32,
) -> WebIdlResult<Ref<DOMPoint>> {
    // The getStartPositionOfChar method is used to get the position of a typographic character after text layout has
    // been performed. When getStartPositionOfChar(charnum) is called, the following steps are run:

    // 1. Let cluster be the result of finding the typographic character for the character at index charnum within the
    //    current element.
    // 2. If cluster is null, then throw an IndexSizeError.
    // NB: Every addressable character here corresponds to the typographic character whose cell it carries, so only an
    //     index past the last character finds nothing.
    let cluster = cell_at(&character_cells(this, cx), charnum)?;

    // 3. Let p be the alignment point of the typographic character that correspond to the character at index charnum,
    //    in the coordinate system of the current element.
    // 4. Return a newly created, detached SVGPoint object representing the point p.
    Ok(allocate(cx.vm(), |_| {
        DOMPoint::new(f64::from(cluster.x), f64::from(cluster.alignment_point_y), 0.0, 1.0)
    }))
}

// https://svgwg.org/svg2-draft/text.html#__svg__SVGTextContentElement__getEndPositionOfChar
pub(crate) fn get_end_position_of_char(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    charnum: u32,
) -> WebIdlResult<Ref<DOMPoint>> {
    // The getEndPositionOfChar method is used to get the trailing position of a typographic character after text
    // layout has been performed. When getEndPositionOfChar(charnum) is called, the following steps are run:

    // 1. Let cluster be the result of finding the typographic character for the character at index charnum within the
    //    current element.
    // 2. If cluster is null, then throw an IndexSizeError.
    let cluster = cell_at(&character_cells(this, cx), charnum)?;

    // 3. Let p be the alignment point of cluster that correspond to the character at index charnum, in the coordinate
    //    system of the current element.
    // 4. Let direction be a unit vector in the direction of the cluster's advance. [...]
    // FIXME: Every advance is taken to run along the x axis of the cell, which holds for the left-to-right horizontal
    //        text that layout shapes.
    let (sin, cos) = ak::math::sincos(cluster.rotation);
    // 5. Let advance be cluster's advance.
    // 6. Set p to p + advance · direction.
    // 7. Return a newly created, detached SVGPoint object representing the point p.
    Ok(allocate(cx.vm(), |_| {
        DOMPoint::new(
            f64::from(cluster.x + cluster.width * cos),
            f64::from(cluster.alignment_point_y + cluster.width * sin),
            0.0,
            1.0,
        )
    }))
}

// https://svgwg.org/svg2-draft/text.html#__svg__SVGTextContentElement__getExtentOfChar
pub(crate) fn get_extent_of_char(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    charnum: u32,
) -> WebIdlResult<Ref<DOMRect>> {
    // The getExtentOfChar method is used to compute a tight bounding box of the glyph cell that corresponds to a given
    // typographic character. When getExtentOfChar(charnum) is called, the following steps are run:

    // 1. Let cluster be the result of finding the typographic character for the character at index charnum within the
    //    current element.
    // 2. If cluster is null, then throw an IndexSizeError.
    // NB: Every addressable character here corresponds to the typographic character whose cell it carries, so finding
    //     it never has to move past charnum, and only an index past the last character finds nothing.
    let cluster = cell_at(&character_cells(this, cx), charnum)?;

    // 3. Let quad be the potentially rotated rectangle in the current element's coordinate system that is the glyph
    //    cell for cluster.
    // 4. Let rect be the rectangle that forms the tightest bounding box around quad in the current element's
    //    coordinate system.
    let [x, y, width, height] = if cluster.rotation == 0.0 {
        [cluster.x, cluster.y, cluster.width, cluster.height]
    } else {
        let (sin, cos) = ak::math::sincos(cluster.rotation);
        let top = cluster.y - cluster.alignment_point_y;
        let bottom = top + cluster.height;
        [
            cluster.x + (cluster.width * cos).min(0.0) + (-top * sin).min(-bottom * sin),
            cluster.alignment_point_y + (cluster.width * sin).min(0.0) + (top * cos).min(bottom * cos),
            // NB: Negative letter spacing can make the advance of a character negative.
            (cluster.width * cos).abs() + (cluster.height * sin).abs(),
            (cluster.width * sin).abs() + (cluster.height * cos).abs(),
        ]
    };
    // 5. Return a newly created DOMRect object representing the rectangle rect.
    Ok(allocate(cx.vm(), |_| {
        DOMRect::new(f64::from(x), f64::from(y), f64::from(width), f64::from(height))
    }))
}

// https://svgwg.org/svg2-draft/text.html#__svg__SVGTextContentElement__getRotationOfChar
pub(crate) fn get_rotation_of_char(this: &DomNode, cx: &BrandedCallContext<'_>, charnum: u32) -> WebIdlResult<f32> {
    // NB: The rotation of the glyph cell is in radians, while the method returns degrees.
    let cluster = cell_at(&character_cells(this, cx), charnum)?;
    Ok(cluster.rotation.to_degrees())
}

// https://svgwg.org/svg2-draft/text.html#__svg__SVGTextContentElement__getCharNumAtPosition
pub(crate) fn get_char_num_at_position(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    point: DOMPointInit,
) -> WebIdlResult<i32> {
    // The getCharNumAtPosition method is used to find which character caused a text glyph to be rendered at a given
    // position in the coordinate system. Because the relationship between characters and glyphs is not one-to-one, only
    // the first character of the relevant typographic character is returned. When getCharNumAtPosition(point) is
    // called, the following steps are run:
    // 1. Assign an index to each character in the DOM within this element, where the first character has index 0.
    // NB: Each addressable character has a cell, in order.
    let cells = character_cells(this, cx);

    // 2. Let last be the highest index assigned to a character.
    // 3. Let charnum be 0.
    // 4. Let result be -1.
    let mut result = -1;

    // 5. While charnum < last:
    // NB: The steps never advance charnum, so this visits every character, including the one at index last.
    let (x, y) = (point.x as f32, point.y as f32);
    for (charnum, cell) in cells.iter().enumerate() {
        // 1. If the character at index charnum corresponds to a typographic character and it is the first character in
        //    document order to correspond to that typographic character, and point in this element's coordinate system
        //    is within the glyph cell for the typographic character, then set result to charnum.
        // NB: No glyph is rendered for a character that is off the path its text is on.
        if !cell.starts_typographic_character || cell.is_off_path {
            continue;
        }
        // NB: A point is within a glyph cell from its left and top edges up to, but not including, its right and bottom
        //     edges.
        // NB: The point is turned back around the alignment point, to where the cell is upright.
        let (sin, cos) = ak::math::sincos(cell.rotation);
        let (from_start_x, from_start_y) = (x - cell.x, y - cell.alignment_point_y);
        let along = from_start_x * cos + from_start_y * sin;
        let across = from_start_y * cos - from_start_x * sin;
        let top = cell.y - cell.alignment_point_y;
        if along >= 0.0 && along < cell.width && across >= top && across < top + cell.height {
            result = i32::try_from(charnum).unwrap_or(i32::MAX);
        }
    }

    // 6. Return result.
    Ok(result)
}
