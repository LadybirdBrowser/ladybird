/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The values that the inline formatting commands of the editing specification read off nodes, and the elements whose
//! style attribute they inspect.
//! https://w3c.github.io/editing/docs/execCommand/#inline-formatting-commands

use crate::css::color_resolution::{EMPTY_INPUT, Rgba, to_color};
use crate::css::computed_color::for_style;
use crate::css::css_enums::keyword;
use crate::css::declaration_block::SharedDeclarationBlock;
use crate::css::property_metadata::property_id;
use crate::css::serialize::{serialize_resolved_style_value_to_utf16, serialize_style_value_to_utf16};
use crate::css::style_compute::color_depends_on_context;
use crate::css::style_value::StyleValueData;
use crate::css::typed_om::parse_value_for_property;
use crate::dom::element::{as_element, inline_style_declarations};
use crate::dom::hooks;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::range::{RangeCell, range_boundary_points};
use crate::dom::strings::units_equal_ascii;
use crate::editing::algorithms::{
    declared_value, for_each_formattable_node_effectively_contained, has_local_name, is_inline_node,
    property_in_style_attribute, resolved_value, string, value_contains_keyword,
};
use crate::html::presentational_hints::{attribute, font_element_presentational_hint};
use crate::stage::MainThread;
use crate::stage::MayRunScript;

/// A command whose value the algorithms below read.
/// https://w3c.github.io/editing/docs/execCommand/#inline-formatting-commands
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Command {
    BackColor,
    Bold,
    CreateLink,
    FontName,
    FontSize,
    ForeColor,
    HiliteColor,
    Italic,
    Strikethrough,
    Subscript,
    Superscript,
    Underline,
    Unlink,
}

impl Command {
    /// https://w3c.github.io/editing/docs/execCommand/#relevant-css-property
    pub(crate) fn relevant_css_property(self) -> Option<u16> {
        match self {
            Self::BackColor | Self::HiliteColor => Some(property_id::BACKGROUND_COLOR),
            Self::Bold => Some(property_id::FONT_WEIGHT),
            Self::FontName => Some(property_id::FONT_FAMILY),
            Self::FontSize => Some(property_id::FONT_SIZE),
            Self::ForeColor => Some(property_id::COLOR),
            Self::Italic => Some(property_id::FONT_STYLE),
            Self::CreateLink
            | Self::Strikethrough
            | Self::Subscript
            | Self::Superscript
            | Self::Underline
            | Self::Unlink => None,
        }
    }

    /// The keyword and the name of the line of "text-decoration" that the strikethrough and underline commands set.
    pub(crate) fn text_decoration_line(self) -> Option<(u16, &'static str)> {
        match self {
            Self::Strikethrough => Some((keyword::LINE_THROUGH, "line-through")),
            Self::Underline => Some((keyword::UNDERLINE, "underline")),
            _ => None,
        }
    }
}

/// What [`parse_a_css_color`] answers about a value.
#[derive(Clone, Copy)]
pub(crate) struct ParsedCssColor {
    /// The sRGB color the value resolves to, or none where it is not a valid CSS color.
    pub rgba: Option<Rgba>,
    /// Whether the value is currentColor.
    pub is_current_color: bool,
    /// Whether the color the value resolves to depends on context: a system color, currentColor, light-dark(), or a
    /// color-mix() over one.
    pub depends_on_context: bool,
}

/// https://drafts.csswg.org/css-color/#parse-a-css-color-value
///
/// Parses `value` with the CSS parser and resolves it to an sRGB color at `context`, if given: a system color or
/// currentColor resolves to its value there.
pub(crate) fn parse_a_css_color(
    main_thread: &MainThread<'_>,
    value: &ak::Utf16String,
    context: Option<NodeRef>,
) -> ParsedCssColor {
    let Some(color) = parse_value_for_property(property_id::COLOR, value) else {
        return ParsedCssColor {
            rgba: None,
            is_current_color: false,
            depends_on_context: false,
        };
    };
    let style = context
        .and_then(|node| node.is_element().then_some(node).or_else(|| node.parent()))
        .filter(|node| node.is_element())
        .and_then(|element| as_element(main_thread, element).installed_style());
    let input = style.map_or(EMPTY_INPUT, |style| for_style(style.computed_values()));
    ParsedCssColor {
        // NB: A parsed color property value that is no color is a CSS-wide keyword, or holds var().
        rgba: to_color(color.data(), &input),
        is_current_color: matches!(color.data(), StyleValueData::Keyword { keyword } if *keyword == keyword::CURRENTCOLOR),
        depends_on_context: color_depends_on_context(color.data()),
    }
}

fn has_attribute(main_thread: &MainThread<'_>, element: NodeRef, name: usize) -> bool {
    attribute(as_element(main_thread, element), name).is_some()
}

fn attribute_value(main_thread: &MainThread<'_>, element: NodeRef, name: usize) -> Option<ak::Utf16String> {
    attribute(as_element(main_thread, element), name).map(|value| value.to_utf16_string())
}

/// The number of declarations of the style attribute declarations `block`, as the length attribute of the
/// declarations counts them.
fn declaration_count(block: &SharedDeclarationBlock) -> usize {
    block.properties().entries().len() + block.custom_properties().len()
}

/// https://w3c.github.io/editing/docs/execCommand/#indentation-element
pub(crate) fn is_indentation_element(main_thread: &mut MainThread<'_>, node: NodeRef) -> bool {
    // An indentation element is either a blockquote,
    if !node.is_element() {
        return false;
    }
    if has_local_name(node, &["blockquote"]) {
        return true;
    }

    // or a div that has a style attribute that sets "margin" or some subproperty of it.
    if !node.class_id().is_a(NodeClassId::HTMLDivElement)
        || !has_attribute(main_thread, node, ak::fly_string_raw!("style"))
    {
        return false;
    }
    inline_style_declarations(main_thread, node).is_some_and(|block| {
        [
            property_id::MARGIN,
            property_id::MARGIN_TOP,
            property_id::MARGIN_RIGHT,
            property_id::MARGIN_BOTTOM,
            property_id::MARGIN_LEFT,
        ]
        .into_iter()
        .any(|property| declared_value(&block, property).is_some())
    })
}

/// https://w3c.github.io/editing/docs/execCommand/#simple-indentation-element
pub(crate) fn is_simple_indentation_element(main_thread: &mut MayRunScript<'_>, node: NodeRef) -> bool {
    // A simple indentation element is an indentation element
    if !is_indentation_element(main_thread, node) {
        return false;
    }
    let block = inline_style_declarations(main_thread, node);

    // that has no attributes except possibly
    as_element(main_thread, node).attributes().iter().all(|attribute| {
        let name = attribute.name().parts().local_name().raw_identity();

        // * a style attribute that sets no properties other than "margin", "border", "padding", or subproperties of
        //   those;
        if name == ak::fly_string_raw!("style") {
            return block.as_ref().is_none_or(|block| {
                block.properties().iter().all(|declaration| {
                    matches!(
                        declaration.property_id,
                        property_id::BORDER
                            | property_id::BORDER_BOTTOM
                            | property_id::BORDER_LEFT
                            | property_id::BORDER_RIGHT
                            | property_id::BORDER_TOP
                            | property_id::MARGIN
                            | property_id::MARGIN_BOTTOM
                            | property_id::MARGIN_LEFT
                            | property_id::MARGIN_RIGHT
                            | property_id::MARGIN_TOP
                            | property_id::PADDING
                            | property_id::PADDING_BOTTOM
                            | property_id::PADDING_LEFT
                            | property_id::PADDING_RIGHT
                            | property_id::PADDING_TOP
                    )
                })
            });
        }

        // * and/or a dir attribute.
        name == ak::fly_string_raw!("dir")
    })
}

/// https://w3c.github.io/editing/docs/execCommand/#simple-modifiable-element
pub(crate) fn is_simple_modifiable_element(main_thread: &mut MainThread<'_>, node: NodeRef) -> bool {
    // A simple modifiable element is an HTML element for which at least one of the following holds:
    if !node.class_id().is_a(NodeClassId::HTMLElement) {
        return false;
    }
    let block = inline_style_declarations(main_thread, node);
    let sets_no_properties = block.as_ref().is_none_or(|block| declaration_count(block) == 0);

    // * It is an a, b, em, font, i, s, span, strike, strong, sub, sup, or u element with no attributes.
    // * It is an a, b, em, font, i, s, span, strike, strong, sub, sup, or u element with exactly one attribute, which
    //   is style, which sets no CSS properties (including invalid or unrecognized properties).
    let attribute_count = as_element(main_thread, node).attributes().len();
    if has_local_name(
        node,
        &[
            "a", "b", "em", "font", "i", "s", "span", "strike", "strong", "sub", "sup", "u",
        ],
    ) {
        if attribute_count == 0 {
            return true;
        }

        if attribute_count == 1 && has_attribute(main_thread, node, ak::fly_string_raw!("style")) && sets_no_properties
        {
            return true;
        }
    }

    // NOTE: All conditions below require exactly one attribute on the element
    if attribute_count != 1 {
        return false;
    }

    // * It is an a element with exactly one attribute, which is href.
    if node.class_id().is_a(NodeClassId::HTMLAnchorElement)
        && has_attribute(main_thread, node, ak::fly_string_raw!("href"))
    {
        return true;
    }

    // * It is a font element with exactly one attribute, which is either color, face, or size.
    if node.class_id().is_a(NodeClassId::HTMLFontElement)
        && [
            ak::fly_string_raw!("color"),
            ak::fly_string_raw!("face"),
            ak::fly_string_raw!("size"),
        ]
        .into_iter()
        .any(|name| has_attribute(main_thread, node, name))
    {
        return true;
    }

    // NOTE: All conditions below require exactly one attribute which is style, that sets one CSS property.
    let Some(block) = block.filter(|block| declaration_count(block) == 1) else {
        return false;
    };
    if !has_attribute(main_thread, node, ak::fly_string_raw!("style")) {
        return false;
    }

    // * It is a b or strong element with exactly one attribute, which is style, and the style attribute sets exactly
    //   one CSS property (including invalid or unrecognized properties), which is "font-weight".
    if has_local_name(node, &["b", "strong"]) && declared_value(&block, property_id::FONT_WEIGHT).is_some() {
        return true;
    }

    // * It is an i or em element with exactly one attribute, which is style, and the style attribute sets exactly one
    //   CSS property (including invalid or unrecognized properties), which is "font-style".
    if has_local_name(node, &["i", "em"]) && declared_value(&block, property_id::FONT_STYLE).is_some() {
        return true;
    }

    // * It is an a, font, or span element with exactly one attribute, which is style, and the style attribute sets
    //   exactly one CSS property (including invalid or unrecognized properties), and that property is not
    //   "text-decoration".
    let text_decoration = declared_value(&block, property_id::TEXT_DECORATION);
    if has_local_name(node, &["a", "font", "span"]) && text_decoration.is_none() {
        return true;
    }

    // * It is an a, font, s, span, strike, or u element with exactly one attribute, which is style, and the style
    //   attribute sets exactly one CSS property (including invalid or unrecognized properties), which is
    //   "text-decoration", which is set to "line-through" or "underline" or "overline" or "none".
    if let Some((text_decoration, _)) = text_decoration
        && has_local_name(node, &["a", "font", "s", "span", "strike", "u"])
    {
        let text_decoration = serialize_style_value_to_utf16(&text_decoration);
        return ["line-through", "underline", "overline", "none"]
            .into_iter()
            .any(|value| text_decoration.iter().copied().eq(value.bytes().map(u16::from)));
    }

    false
}

/// https://w3c.github.io/editing/docs/execCommand/#specified-command-value
pub(crate) fn specified_command_value(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    command: Command,
) -> Option<ak::Utf16String> {
    // 1. If command is "backColor" or "hiliteColor" and the Element's display property does not have resolved value
    //    "inline", return null.
    if matches!(command, Command::BackColor | Command::HiliteColor) {
        let display = hooks::resolved_display(main_thread, element);
        if !display.has_value || !display.is_inline_outside || !display.is_flow_inside {
            return None;
        }
    }

    // 2. If command is "createLink" or "unlink":
    if matches!(command, Command::CreateLink | Command::Unlink) {
        // 1. If element is an a element and has an href attribute, return the value of that attribute.
        // 2. Return null.
        return attribute_value(main_thread, element, ak::fly_string_raw!("href"));
    }

    // 3. If command is "subscript" or "superscript":
    if matches!(command, Command::Subscript | Command::Superscript) {
        // 1. If element is a sup, return "superscript".
        if has_local_name(element, &["sup"]) {
            return Some(string("superscript"));
        }

        // 2. If element is a sub, return "subscript".
        if has_local_name(element, &["sub"]) {
            return Some(string("subscript"));
        }

        // 3. Return null.
        return None;
    }

    // 4. If command is "strikethrough", and element has a style attribute set, and that attribute sets
    //    "text-decoration":
    // AD-HOC: The style attribute stores expanded longhands, and a reconstructed `text-decoration` shorthand is not
    //         a value list, so read the `text-decoration-line` longhand the attribute sets.
    // 6. If command is "underline", and element has a style attribute set, and that attribute sets "text-decoration":
    // AD-HOC: Read the `text-decoration-line` longhand, as above.
    if let Some((line_keyword, line_name)) = command.text_decoration_line()
        && let Some(text_decoration_line) =
            property_in_style_attribute(main_thread, element, property_id::TEXT_DECORATION_LINE)
    {
        // 1. If element's style attribute sets "text-decoration" to a value containing "line-through", return
        //    "line-through".
        // 2. Return null.
        // NB: The substeps of step 6 are the same, with "underline" in place of "line-through".
        return value_contains_keyword(&text_decoration_line, line_keyword).then(|| string(line_name));
    }

    // 5. If command is "strikethrough" and element is an s or strike element, return "line-through".
    if command == Command::Strikethrough && has_local_name(element, &["s", "strike"]) {
        return Some(string("line-through"));
    }

    // 7. If command is "underline" and element is a u element, return "underline".
    if command == Command::Underline && has_local_name(element, &["u"]) {
        return Some(string("underline"));
    }

    // 8. Let property be the relevant CSS property for command.
    // 9. If property is null, return null.
    let property = command.relevant_css_property()?;

    // 10. If element has a style attribute set, and that attribute has the effect of setting property, return the value
    //     that it sets property to.
    if let Some(block) = inline_style_declarations(main_thread, element)
        && let Some((value, _)) = declared_value(&block, property)
    {
        let value = serialize_style_value_to_utf16(&value);
        if !value.is_empty() {
            return Some(ak::Utf16String::from_utf16(&value));
        }
    }

    // 11. If element is a font element that has an attribute whose effect is to create a presentational hint for
    //     property, return the value that the hint sets property to. (For a size of 7, this will be the non-CSS value
    //     "xxx-large".)
    if element.class_id().is_a(NodeClassId::HTMLFontElement)
        && let Some(hint) = font_element_presentational_hint(as_element(main_thread, element), property)
    {
        return Some(ak::Utf16String::from_utf16(&serialize_style_value_to_utf16(&hint)));
    }

    // 12. If element is in the following list, and property is equal to the CSS property name listed for it, return the
    //     string listed for it.
    //     * b, strong: font-weight: "bold"
    //     * i, em: font-style: "italic"
    if property == property_id::FONT_WEIGHT && has_local_name(element, &["b", "strong"]) {
        return Some(string("bold"));
    }
    if property == property_id::FONT_STYLE && has_local_name(element, &["i", "em"]) {
        return Some(string("italic"));
    }

    // 13. Return null.
    None
}

/// https://w3c.github.io/editing/docs/execCommand/#effective-command-value
pub(crate) fn effective_command_value(
    main_thread: &mut MayRunScript<'_>,
    mut node: NodeRef,
    command: Command,
) -> Option<ak::Utf16String> {
    // 1. If neither node nor its parent is an Element, return null.
    // 2. If node is not an Element, return the effective command value of its parent for command.
    if !node.is_element() {
        node = node.parent().filter(|parent| parent.is_element())?;
    }

    // 3. If command is "createLink" or "unlink":
    if matches!(command, Command::CreateLink | Command::Unlink) {
        // 1. While node is not null, and is not an a element that has an href attribute, set node to its parent.
        // 2. If node is null, return null.
        let anchor = node.inclusive_ancestors().find(|node| {
            node.class_id().is_a(NodeClassId::HTMLAnchorElement)
                && has_attribute(main_thread, *node, ak::fly_string_raw!("href"))
        })?;

        // 3. Return the value of node's href attribute.
        return attribute_value(main_thread, anchor, ak::fly_string_raw!("href"));
    }

    // 4. If command is "backColor" or "hiliteColor":
    if matches!(command, Command::BackColor | Command::HiliteColor) {
        // 1. While the resolved value of "background-color" on node is any fully transparent value, and node's parent
        //    is an Element, set node to its parent.
        // NB: The resolved value of a color is its used value, which resolves against no style.
        let mut background_color = resolved_value(main_thread, node, property_id::BACKGROUND_COLOR);
        while background_color
            .as_ref()
            .is_some_and(|color| to_color(color.data(), &EMPTY_INPUT).is_some_and(|color| color.a == 0))
            && let Some(parent) = node.parent().filter(|parent| parent.is_element())
        {
            node = parent;
            background_color = resolved_value(main_thread, node, property_id::BACKGROUND_COLOR);
        }

        // 2. Return the resolved value of "background-color" for node.
        return background_color
            .map(|color| ak::Utf16String::from_utf16(&serialize_resolved_style_value_to_utf16(color.data())));
    }

    // 5. If command is "subscript" or "superscript":
    if matches!(command, Command::Subscript | Command::Superscript) {
        // 1. Let affected by subscript and affected by superscript be two boolean variables, both initially false.
        let mut affected_by_subscript = false;
        let mut affected_by_superscript = false;

        // 2. While node is an inline node:
        let mut current = Some(node);
        while let Some(inline_node) = current
            && is_inline_node(main_thread, inline_node)
        {
            // 1. If node is a sub, set affected by subscript to true.
            if has_local_name(inline_node, &["sub"]) {
                affected_by_subscript = true;
            }
            // 2. Otherwise, if node is a sup, set affected by superscript to true.
            else if has_local_name(inline_node, &["sup"]) {
                affected_by_superscript = true;
            }

            // 3. Set node to its parent.
            current = inline_node.parent();
        }

        return match (affected_by_subscript, affected_by_superscript) {
            // 3. If affected by subscript and affected by superscript are both true, return the string "mixed".
            (true, true) => Some(string("mixed")),
            // 4. If affected by subscript is true, return "subscript".
            (true, false) => Some(string("subscript")),
            // 5. If affected by superscript is true, return "superscript".
            (false, true) => Some(string("superscript")),
            // 6. Return null.
            (false, false) => None,
        };
    }

    // 6. If command is "strikethrough", and the "text-decoration" property of node or any of its ancestors has resolved
    //    value containing "line-through", return "line-through". Otherwise, return null.
    // 7. If command is "underline", and the "text-decoration" property of node or any of its ancestors has resolved
    //    value containing "underline", return "underline". Otherwise, return null.
    if let Some((line_keyword, line_name)) = command.text_decoration_line() {
        return node
            .inclusive_ancestors()
            .any(|ancestor| {
                resolved_value(main_thread, ancestor, property_id::TEXT_DECORATION_LINE)
                    .is_some_and(|value| value_contains_keyword(value.data(), line_keyword))
            })
            .then(|| string(line_name));
    }

    // 8. Return the resolved value for node of the relevant CSS property for command.
    let property = command
        .relevant_css_property()
        .expect("every other command has a relevant CSS property");
    resolved_value(main_thread, node, property)
        .map(|value| ak::Utf16String::from_utf16(&serialize_resolved_style_value_to_utf16(value.data())))
}

/// https://w3c.github.io/editing/docs/execCommand/#standard-inline-value-command
pub(crate) fn standard_inline_indeterminate(
    main_thread: &mut MayRunScript<'_>,
    active_range: Option<&RangeCell>,
    command: Command,
) -> bool {
    // If a command is a standard inline value command, it is indeterminate if among formattable nodes that are
    // effectively contained in the active range, there are two that have distinct effective command values.
    let Some(active_range) = active_range else {
        return false;
    };
    let mut first_node_value = None;
    let mut has_distinct_values = false;
    for_each_formattable_node_effectively_contained(main_thread, active_range, |main_thread, node| {
        let Some(node_value) = effective_command_value(main_thread, node, command) else {
            return true;
        };
        if let Some(first_node_value) = &first_node_value {
            has_distinct_values = *first_node_value != node_value;
            return !has_distinct_values;
        }
        first_node_value = Some(node_value);
        true
    });
    has_distinct_values
}

/// https://w3c.github.io/editing/docs/execCommand/#standard-inline-value-command
pub(crate) fn standard_inline_value(
    main_thread: &mut MayRunScript<'_>,
    active_range: Option<&RangeCell>,
    command: Command,
) -> ak::Utf16String {
    let Some(active_range) = active_range else {
        return ak::Utf16String::default();
    };

    // Its value is the effective command value of the first formattable node that is effectively contained in the
    // active range;
    let mut value = None;
    for_each_formattable_node_effectively_contained(main_thread, active_range, |main_thread, node| {
        value = effective_command_value(main_thread, node, command);
        false
    });

    // or if there is no such node, the effective command value of the active range's start node;
    if value.is_none() {
        let ((start_node, _), _) = range_boundary_points(main_thread, active_range);
        value = effective_command_value(main_thread, NodeRef::from(start_node), command);
    }

    // or if that is null, the empty string.
    value.unwrap_or_default()
}

/// https://w3c.github.io/editing/docs/execCommand/#the-subscript-command
/// NB: The superscript command is indeterminate in the same way, with "superscript" in place of "subscript".
pub(crate) fn subscript_or_superscript_indeterminate(
    main_thread: &mut MayRunScript<'_>,
    active_range: Option<&RangeCell>,
    command: Command,
) -> bool {
    let own_value = match command {
        Command::Subscript => "subscript",
        Command::Superscript => "superscript",
        _ => unreachable!("the command is subscript or superscript"),
    };
    let Some(active_range) = active_range else {
        return false;
    };

    // True if either among formattable nodes that are effectively contained in the active range, there is at least one
    // with effective command value "subscript" and at least one with some other effective command value;
    let mut has_own_value = false;
    let mut has_other_value = false;
    let mut has_mixed_value = false;
    for_each_formattable_node_effectively_contained(main_thread, active_range, |main_thread, node| {
        let Some(node_value) = effective_command_value(main_thread, node, command) else {
            return true;
        };
        if units_equal_ascii(node_value.as_units(), own_value) {
            has_own_value = true;
        } else {
            has_other_value = true;
            has_mixed_value |= units_equal_ascii(node_value.as_units(), "mixed");
        }
        !(has_own_value && has_other_value)
    });
    if has_own_value && has_other_value {
        return true;
    }

    // or if there is some formattable node effectively contained in the active range with effective command value
    // "mixed". Otherwise false.
    has_mixed_value
}
