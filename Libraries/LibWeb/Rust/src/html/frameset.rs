/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The frameset element, https://html.spec.whatwg.org/multipage/obsolete.html#frameset
//!
//! NB: A frameset element gives the style engine what layout and painting need from its attributes and children: the
//!     tracks of its rows and columns, which of the borders between them are drawn and in which color, and how thick
//!     its borders are, see https://html.spec.whatwg.org/multipage/rendering.html#frames-and-framesets. It publishes
//!     them as the style engine identifies it, and again whenever something they depend on changes.

use ak::Utf16StringUnits;

use super::body;
use super::microsyntaxes::code_units;
use super::microsyntaxes::is_ascii_digit;
use super::microsyntaxes::parse_integer;
use super::microsyntaxes::parse_legacy_color_value;
use super::presentational_hints::attribute;
use crate::css::style::boundary::StyleChange;
use crate::css::style::bridge::FfiFrameSetBorder;
use crate::css::style::bridge::FfiFrameSetDimension;
use crate::css::style::bridge::FfiFrameSetDimensionUnit;
use crate::dom::element_steps::ChildrenChangeKind;
use crate::dom::event_handlers;
use crate::dom::node::Node;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::strings::BorrowedString;
use crate::layout::layout_changes::LayoutChange;
use crate::render_state::ArenaChange;
use crate::stage::MainThread;
use ak::character_types::is_ascii_space;

crate::stage::main_thread_ffi_entries!(without_host);

/// `input` without the ASCII whitespace at its start and end, as AK's trim_ascii_whitespace() has it.
fn trim_ascii_space(input: &[u16]) -> &[u16] {
    let start = input
        .iter()
        .position(|&unit| !is_ascii_space(unit))
        .unwrap_or(input.len());
    let end = input
        .iter()
        .rposition(|&unit| !is_ascii_space(unit))
        .map_or(start, |last| last + 1);
    &input[start..end]
}

/// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#rules-for-parsing-a-list-of-dimensions
fn parse_a_list_of_dimensions(raw_input: &[u16]) -> Vec<FfiFrameSetDimension> {
    // 1. Let raw input be the string being parsed.
    // 2. If the last character in raw input is a U+002C COMMA character (,), then remove that character from raw input.
    let raw_input = raw_input.strip_suffix(&[u16::from(b',')]).unwrap_or(raw_input);

    // 3. Split the string raw input on commas. Let raw tokens be the resulting list of tokens.
    // NB: A comma at the end of raw input ends the token before it rather than starting an empty one, and the empty
    //     string has no tokens.
    let raw_tokens = raw_input
        .strip_suffix(&[u16::from(b',')])
        .unwrap_or(raw_input)
        .split(|&unit| unit == u16::from(b','))
        .filter(|_| !raw_input.is_empty())
        .map(trim_ascii_space);

    // 4. Let result be an empty list of number/unit pairs.
    let mut result = Vec::new();

    // 5. For each token in raw tokens, run the following substeps:
    for input in raw_tokens {
        // 1. Let input be the token.
        // 2. Let position be a pointer into input, initially pointing at the start of the string.
        let mut position = 0;
        let at = |position: usize| input.get(position).copied();

        // 3. Let value be the number 0.
        let mut value = 0.0_f64;

        // 4. Let unit be absolute.
        let mut unit = FfiFrameSetDimensionUnit::Absolute;

        // 5. If position is past the end of input, set unit to relative and jump to the last substep.
        if position >= input.len() {
            unit = FfiFrameSetDimensionUnit::Relative;
        } else {
            // 6. If the character at position is an ASCII digit, collect a sequence of code points that are ASCII
            //    digits from input given position, interpret the resulting sequence as an integer in base ten, and
            //    increment value by that integer.
            while let Some(digit) = at(position).filter(|&unit| is_ascii_digit(unit)) {
                value = value * 10.0 + f64::from(digit - u16::from(b'0'));
                position += 1;
            }

            // 7. If the character at position is U+002E (.):
            if at(position) == Some(u16::from(b'.')) {
                position += 1;

                // 1. Collect a sequence of code points consisting of ASCII whitespace and ASCII digits from input
                //    given position. Let s be the resulting sequence.
                // 2. Remove all ASCII whitespace in s.
                // 3. If s is not the empty string:
                //    1. Let length be the number of characters in s (after the spaces were removed).
                //    2. Let fraction be the result of interpreting s as a base-ten integer, and then dividing that
                //       number by 10^length.
                //    3. Increment value by fraction.
                let mut scale = 0.1;
                while let Some(unit) = at(position).filter(|&unit| is_ascii_digit(unit) || is_ascii_space(unit)) {
                    if is_ascii_digit(unit) {
                        value += f64::from(unit - u16::from(b'0')) * scale;
                        scale /= 10.0;
                    }
                    position += 1;
                }
            }

            // 8. Skip ASCII whitespace within input given position.
            while at(position).is_some_and(is_ascii_space) {
                position += 1;
            }

            // 9. If the character at position is a U+0025 PERCENT SIGN character (%), then set unit to percentage.
            //    Otherwise, if the character at position is a U+002A ASTERISK character (*), then set unit to
            //    relative.
            if at(position) == Some(u16::from(b'%')) {
                unit = FfiFrameSetDimensionUnit::Percentage;
            } else if at(position) == Some(u16::from(b'*')) {
                unit = FfiFrameSetDimensionUnit::Relative;
            }
        }

        // 10. Add an entry to result consisting of the number given by value and the unit given by unit.
        result.push(FfiFrameSetDimension { value, unit });
    }

    // 6. Return the list result.
    result
}

/// The code units of the value of the attribute of `element` whose qualified name is `name`, if it has one.
fn attribute_code_units(element: Node<'_>, name: &str) -> Option<super::microsyntaxes::CodeUnits> {
    let element = element.as_element().expect("only an element has attributes");
    attribute(element, name).map(|value| code_units(value.units()))
}

fn is_frameset(node: Node<'_>) -> bool {
    node.class_id().is_a(NodeClassId::HTMLFrameSetElement)
}

/// The parent of `element`, if it is a frameset element.
fn parent_frameset(element: Node<'_>) -> Option<Node<'_>> {
    element.parent().filter(|&parent| is_frameset(parent))
}

/// https://html.spec.whatwg.org/multipage/rendering.html#has-a-border
fn has_a_border(element: Node<'_>) -> bool {
    // 1. If the element has a frameborder attribute whose value is not the empty string and whose first character is
    //    either a U+0031 DIGIT ONE (1) character, a U+0079 LATIN SMALL LETTER Y character (y), or a U+0059 LATIN
    //    CAPITAL LETTER Y character (Y), then return true.
    // 2. Otherwise, if the element has a frameborder attribute, return false.
    let mut frameborder = attribute_code_units(element, "frameborder");

    // INTEROP: On a frameset element, other browsers treat every value but "yes", "1", "no" and "0" as a missing
    //          attribute.
    if is_frameset(element)
        && let Some(value) = &frameborder
    {
        let is_one_of = |expected: &str| {
            value.len() == expected.len()
                && value
                    .iter()
                    .zip(expected.bytes())
                    .all(|(&unit, byte)| u8::try_from(unit).is_ok_and(|unit| unit.eq_ignore_ascii_case(&byte)))
        };
        if !is_one_of("yes") && !is_one_of("no") && !is_one_of("1") && !is_one_of("0") {
            frameborder = None;
        }
    }

    if let Some(value) = frameborder {
        return value
            .first()
            .is_some_and(|&first| b"1yY".map(u16::from).contains(&first));
    }

    // 3. Otherwise, if the element has a parent element that is a frameset element, then return true if that element
    //    has a border, and false if it does not.
    if let Some(parent) = parent_frameset(element) {
        return has_a_border(parent);
    }

    // 4. Otherwise, return true.
    true
}

/// https://html.spec.whatwg.org/multipage/rendering.html#frame-border-colour
/// NB: The color is ARGB, as a Gfx::Color's value has it.
fn frame_border_color(element: Node<'_>) -> u32 {
    // 1. If the element has a bordercolor attribute, and applying the rules for parsing a legacy color value to that
    //    attribute's value does not return failure, then return the color so obtained.
    if let Some([red, green, blue, alpha]) =
        attribute_code_units(element, "bordercolor").and_then(|value| parse_legacy_color_value(&value))
    {
        return u32::from_be_bytes([alpha, red, green, blue]);
    }

    // 2. Otherwise, if the element has a parent element that is a frameset element, then return the frame border color
    //    of that element.
    if let Some(parent) = parent_frameset(element) {
        return frame_border_color(parent);
    }

    // 3. Otherwise, return gray.
    u32::from_be_bytes([255, 128, 128, 128])
}

// INTEROP: The specification does not define how thick a border is. Other browsers default to 6 pixels, honor a border
//          attribute that a nested frameset inherits, and make a border with a negative thickness 1 pixel thick.
fn frame_border_thickness(element: Node<'_>) -> u32 {
    const DEFAULT_BORDER_THICKNESS: u32 = 6;

    if !has_a_border(element) {
        return 0;
    }
    if let Some(border) = attribute_code_units(element, "border") {
        let thickness = parse_integer(&border).unwrap_or(0);
        return u32::try_from(thickness).unwrap_or(1);
    }
    if let Some(parent) = parent_frameset(element) {
        return frame_border_thickness(parent);
    }
    DEFAULT_BORDER_THICKNESS
}

/// Gives the style engine what layout and painting need from the attributes and children of `element`, a frameset
/// element that it identified.
/// https://html.spec.whatwg.org/multipage/rendering.html#frames-and-framesets
fn publish_layout_data(main_thread: &MainThread<'_>, element: NodeRef) {
    let element = element.read(main_thread);
    let Some(node) = element.core().style_node_id() else {
        return;
    };
    let Some(host) = element.document_core().style_engine_host() else {
        return;
    };

    // 1. The cols and rows variables are lists of zero or more pairs consisting of a number and a unit, the unit being
    //    one of percentage, relative, and absolute.
    //    Use the rules for parsing a list of dimensions to parse the value of the element's cols attribute, if there is
    //    one. Let cols be the result, or an empty list if there is no such attribute.
    //    Use the rules for parsing a list of dimensions to parse the value of the element's rows attribute, if there is
    //    one. Let rows be the result, or an empty list if there is no such attribute.
    let parse_attribute =
        |name| attribute_code_units(element, name).map_or_else(Vec::new, |value| parse_a_list_of_dimensions(&value));
    let mut cols = parse_attribute("cols");
    let mut rows = parse_attribute("rows");

    let finish_list = |list: &mut Vec<FfiFrameSetDimension>| {
        // 2. For any of the entries in cols or rows that have the number zero and the unit relative, change the entry's
        //    number to one.
        for entry in list.iter_mut() {
            if entry.value == 0.0 && entry.unit == FfiFrameSetDimensionUnit::Relative {
                entry.value = 1.0;
            }
        }

        // 3. If cols has no entries, then add a single entry consisting of the value 1 and the unit relative to cols.
        //    If rows has no entries, then add a single entry consisting of the value 1 and the unit relative to rows.
        if list.is_empty() {
            list.push(FfiFrameSetDimension {
                value: 1.0,
                unit: FfiFrameSetDimensionUnit::Relative,
            });
        }
    };
    finish_list(&mut cols);
    finish_list(&mut rows);

    // If the frameset element has a border, draw an outer set of borders around the rectangles, using the element's
    // frame border color.
    // INTEROP: Other browsers do not draw an outer set of borders.

    // For each rectangle, if there is an element assigned to that rectangle, and that element has a border, draw an
    // inner set of borders around that rectangle, using the element's frame border color.
    // NB: Neighboring rectangles share the border between them, so this records which of the borders between tracks
    //     are drawn. Where two elements have a border in common, the color of the later one is used.
    let undrawn = FfiFrameSetBorder {
        is_drawn: false,
        color: 0,
    };
    let mut borders = vec![undrawn; cols.len() + rows.len()];
    let (column_borders, row_borders) = borders.split_at_mut(cols.len());
    let mut child_index = 0;
    let mut next = element.first_child();
    while let Some(child) = next {
        next = child.next_sibling();
        if !child.class_id().is_a(NodeClassId::HTMLFrameElement) && !is_frameset(child) {
            continue;
        }
        let column = child_index % cols.len();
        let row = child_index / cols.len();
        if row >= rows.len() {
            break;
        }
        if has_a_border(child) {
            let drawn = FfiFrameSetBorder {
                is_drawn: true,
                color: frame_border_color(child),
            };
            if column > 0 {
                column_borders[column - 1] = drawn;
            }
            if column + 1 < cols.len() {
                column_borders[column] = drawn;
            }
            if row > 0 {
                row_borders[row - 1] = drawn;
            }
            if row + 1 < rows.len() {
                row_borders[row] = drawn;
            }
        }
        child_index += 1;
    }

    let border_thickness = frame_border_thickness(element);
    host.queue_change(ArenaChange::Style(StyleChange::SetElementFrameSetLayout {
        node,
        columns: cols.into(),
        rows: rows.into(),
        borders: borders.into(),
        border_thickness,
    }));
}

/// Publishes the layout data of `element`, a frameset element, and has its box take them.
fn own_layout_data_changed(main_thread: &MainThread<'_>, element: NodeRef) {
    publish_layout_data(main_thread, element);
    let element = element.read(main_thread);
    if let Some(host) = element.document_core().style_engine_host()
        && let Some(element) = element.core().style_node_id()
    {
        host.queue_change(ArenaChange::Layout(LayoutChange::RestampFrameSetLayout { element }));
    }
}

/// Publishes the layout data of `element`, a frameset element, and of the frameset elements nested in it.
fn layout_data_changed(main_thread: &MainThread<'_>, element: NodeRef) {
    own_layout_data_changed(main_thread, element);

    // NB: A nested frameset inherits whether it has a border, and the thickness and color of its borders.
    let mut next = element.first_child();
    while let Some(child) = next {
        next = child.next_sibling();
        if child.class_id().is_a(NodeClassId::HTMLFrameSetElement) {
            layout_data_changed(main_thread, child);
        }
    }
}

/// The attribute change steps of a frameset element, for its layout data and the event handlers of its window.
pub(crate) fn attribute_change_steps(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    name: &QualifiedNameImpl,
    _old_value: Option<BorrowedString>,
    _value_changed: bool,
) {
    let Utf16StringUnits::Ascii(local_name) = name.local_name().units() else {
        return;
    };
    // NB: These match the local name of the attribute, whatever its namespace.
    if body::WINDOW_EVENT_HANDLER_CONTENT_ATTRIBUTES.contains(&local_name) {
        let value = body::changed_attribute_value(main_thread, element, name, |value| value.raw());
        // SAFETY: The name holds a reference to its local name for the call.
        let local_name = unsafe { BorrowedString::from_raw(name.local_name().raw_identity()) };
        event_handlers::element_event_handler_attribute_changed(
            main_thread,
            element,
            event_handlers::EventHandlerContentAttributes::GlobalAndWindow,
            &local_name,
            value,
        );
        return;
    }
    if name.namespace().is_some() {
        return;
    }
    let is_border_of_parent = matches!(local_name, b"frameborder" | b"bordercolor");
    if !is_border_of_parent && !matches!(local_name, b"cols" | b"rows" | b"border") {
        return;
    }
    layout_data_changed(main_thread, element);

    // NB: A parent frameset draws the borders of this frameset's rectangle from its frameborder and bordercolor.
    if is_border_of_parent
        && let Some(parent) = element.parent()
        && parent.class_id().is_a(NodeClassId::HTMLFrameSetElement)
    {
        own_layout_data_changed(main_thread, parent);
    }
}

/// The children changed steps of a frameset element.
pub(crate) fn children_changed_steps(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    _: ChildrenChangeKind,
    _: Option<NodeRef>,
) {
    own_layout_data_changed(main_thread, element);

    // NB: A frameset that just arrived can have inherited something else. The steps do not say which child arrived, so
    //     this publishes the layout data of every nested frameset again, which gives the same result.
    let mut next = element.first_child();
    while let Some(child) = next {
        next = child.next_sibling();
        if child.class_id().is_a(NodeClassId::HTMLFrameSetElement) {
            layout_data_changed(main_thread, child);
        }
    }
}

/// Publishes the layout data of `element`, a frameset element, as the style engine identifies it.
///
/// # Safety
///
/// The element must be a live frameset element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_frameset_element_publish_layout_data(element: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    publish_layout_data(&main_thread, element);
}

/// Publishes the layout data of `element`, a frameset element, and of the frameset elements nested in it, as the
/// frameborder or bordercolor attribute of a frame element that is its child changes.
///
/// # Safety
///
/// The element must be a live frameset element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_frameset_element_layout_data_changed(element: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    layout_data_changed(&main_thread, element);
}
