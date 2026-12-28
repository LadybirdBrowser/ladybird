/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::css::parser::grid_parser::is_custom_ident_placement;
use crate::css::parser::value_parser::{ParseContext, ParseOutcome, parse_css_value};
use crate::css::property_metadata::{longhands_for_shorthand, property_id};
use crate::css::style_value::{GridTemplateAreaPayload, GridTrackSizeListPayload, ShorthandPayload, StyleValueBox};
use crate::css::style_value::{RetainedPropertyIdList, RetainedStyleValueData, RetainedStyleValueDataList};
use crate::css::style_value_arc::StyleValueArc;
use std::borrow::Cow;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serialize_shorthands_and_calculated_transforms_without_cpp_on_a_worker() {
        std::thread::spawn(|| {
            for (property, source, expected) in [
                (
                    property_id::ANIMATION,
                    "2s ease 1s 3 alternate both paused 雪",
                    "2s 1s 3 alternate both paused 雪",
                ),
                (
                    property_id::ANIMATION,
                    "1s linear linear, 2s ease-in 雨",
                    "1s linear linear, 2s ease-in 雨",
                ),
                (
                    property_id::TRANSITION,
                    "opacity 1s ease 2s, color 3s linear",
                    "opacity 1s 2s, color 3s linear",
                ),
                (
                    property_id::SCROLL_TIMELINE,
                    "--雪 inline, --雨 block",
                    "--雪 inline, --雨",
                ),
                (
                    property_id::BACKGROUND,
                    "url(a.png), linear-gradient(red, blue)",
                    "url(\"a.png\"), linear-gradient(red, blue)",
                ),
                (
                    property_id::MASK,
                    "url(a.svg) left top / 20px 30px no-repeat padding-box no-clip",
                    "url(\"a.svg\") left top / 20px 30px no-repeat padding-box no-clip",
                ),
                (property_id::BORDER, "1px solid red", "1px solid red"),
                (property_id::BORDER_BLOCK, "1px solid red", "1px solid red"),
                (property_id::BORDER_INLINE, "medium solid currentcolor", "solid"),
                (
                    property_id::FONT,
                    "italic small-caps bold condensed 20px / 1.5 '雪'",
                    "italic small-caps bold condensed 20px / 1.5 雪",
                ),
                (
                    property_id::GRID,
                    "auto-flow dense 20px / 1fr 2fr",
                    "auto-flow dense 20px / 1fr 2fr",
                ),
                (
                    property_id::GRID_TEMPLATE,
                    "[start] '雪 雨' minmax(10px, 1fr) [end] / 1fr 2fr",
                    "[start] \"雪 雨\" minmax(10px, 1fr) [end] / 1fr 2fr",
                ),
                (property_id::ROTATE, "calc(1 + 1) 0 0 30deg", "calc(2) 0 0 30deg"),
                (property_id::SCALE, "calc(1 + 1) calc(50%)", "calc(2) calc(50%)"),
                (
                    property_id::TRANSFORM,
                    "scale(0.00001%)",
                    "scale(1.0000000000000001e-7)",
                ),
            ] {
                let units: Vec<u16> = source.encode_utf16().collect();
                let value = parse(property, TokenizerInput::Utf16(&units)).unwrap();
                let result = text(&value, SerializationMode::Normal).into_utf16();
                assert_eq!(result, expected.encode_utf16().collect::<Vec<_>>(), "{source}");
            }
            assert_eq!(crate::css::ffi_stats::CPP_CALLBACK_COUNT.get(), 0);
        })
        .join()
        .unwrap();
    }
    #[test]
    fn font_synthesis_four_keyword_initial_round_trip() {
        let value = initial(property_id::FONT_SYNTHESIS);
        assert_eq!(
            text(value.as_ref(), SerializationMode::Normal).into_utf16(),
            "weight style small-caps position".encode_utf16().collect::<Vec<_>>()
        );
    }

    #[test]
    fn font_synthesis_four_keyword_combinations() {
        let components = [
            (property_id::FONT_SYNTHESIS_WEIGHT, "weight"),
            (property_id::FONT_SYNTHESIS_STYLE, "style"),
            (property_id::FONT_SYNTHESIS_SMALL_CAPS, "small-caps"),
            (property_id::FONT_SYNTHESIS_POSITION, "position"),
        ];
        let mut missing = Vec::new();
        for mask in 0..16 {
            let names = components
                .iter()
                .enumerate()
                .filter(|(index, _)| mask & (1 << index) != 0)
                .map(|(_, (_, name))| *name)
                .collect::<Vec<_>>();
            let expected = if names.is_empty() {
                "none".to_owned()
            } else {
                names.join(" ")
            };
            let source = if names.is_empty() {
                "none".to_owned()
            } else {
                names.iter().rev().copied().collect::<Vec<_>>().join(" ")
            };
            let units: Vec<_> = source.encode_utf16().collect();
            let Some(value) = parse(property_id::FONT_SYNTHESIS, TokenizerInput::Utf16(&units)) else {
                missing.push(source);
                continue;
            };
            assert_eq!(
                text(&value, SerializationMode::Normal).into_utf16(),
                expected.encode_utf16().collect::<Vec<_>>(),
                "{source}"
            );
            for (index, (property, _)) in components.iter().enumerate() {
                let expected = if mask & (1 << index) != 0 {
                    keyword::AUTO
                } else {
                    keyword::NONE
                };
                assert!(
                    matches!(longhand(&value, *property), Some(StyleValueData::Keyword { keyword }) if *keyword == expected),
                    "{source}"
                );
            }
        }
        assert!(missing.is_empty(), "rejected valid combinations: {missing:?}");
    }

    #[test]
    fn font_synthesis_four_keyword_invalid_values() {
        for source in [
            "position position",
            "position none",
            "none position",
            "none none",
            "weight style small-caps position weight",
            "position unsupported",
            "oblique-only",
        ] {
            let units: Vec<_> = source.encode_utf16().collect();
            assert!(
                parse(property_id::FONT_SYNTHESIS, TokenizerInput::Utf16(&units)).is_none(),
                "{source}"
            );
        }
    }

    #[test]
    fn font_synthesis_ordinary_and_css_wide_serialization_controls() {
        for (source, expected) in [
            ("none", "none"),
            ("style weight", "weight style"),
            ("small-caps weight style", "weight style small-caps"),
            ("initial", "initial"),
            ("inherit", "inherit"),
            ("unset", "unset"),
            ("revert", "revert"),
            ("revert-layer", "revert-layer"),
        ] {
            let units: Vec<_> = source.encode_utf16().collect();
            let value = parse(property_id::FONT_SYNTHESIS, TokenizerInput::Utf16(&units)).unwrap();
            assert_eq!(
                text(&value, SerializationMode::Normal).into_utf16(),
                expected.encode_utf16().collect::<Vec<_>>()
            );
        }
        for source in ["oblique-only", "weight weight", "none weight"] {
            let units: Vec<_> = source.encode_utf16().collect();
            assert!(
                parse(property_id::FONT_SYNTHESIS, TokenizerInput::Utf16(&units)).is_none(),
                "{source}"
            );
        }
    }
}

fn longhand(value: &StyleValueData, property: u16) -> Option<&StyleValueData> {
    let StyleValueData::Shorthand(shorthand_payload) = value else {
        return None;
    };
    let ShorthandPayload {
        sub_properties, values, ..
    } = &**shorthand_payload;
    values
        .as_slice()
        .get(sub_properties.as_slice().iter().position(|id| *id == property)?)
        .map(|value| value.data())
}

fn parse(property: u16, source: TokenizerInput<'_>) -> Option<StyleValueArc> {
    use crate::css::css_tokenizer::tokenize_for_parser;
    use crate::css::parser::component_value::consume_a_list_of_component_values;
    let values = consume_a_list_of_component_values(tokenize_for_parser(source)).ok()?;
    // All fields are booleans, integers, or nullable pointers. Serialization has no document context.
    let context = ParseContext::default();
    match parse_css_value(&context, property, &values) {
        ParseOutcome::Parsed(value) => Some(value),
        _ => None,
    }
}

pub(super) fn initial(property: u16) -> Cow<'static, StyleValueData> {
    let longhands = longhands_for_shorthand(property);
    if !longhands.is_empty() {
        return Cow::Owned(StyleValueData::Shorthand(StyleValueBox::new(ShorthandPayload {
            shorthand_property: property,
            sub_properties: RetainedPropertyIdList::from_vec(longhands.to_vec()),
            values: RetainedStyleValueDataList::from_retained_values(
                longhands
                    .iter()
                    .map(|id| RetainedStyleValueData::from_owned(initial(*id).into_owned()))
                    .collect(),
            ),
        })));
    }
    // Every longhand's initial value parses, which value_parser's tests check.
    crate::css::style_compute::initial_value(property).map_or(
        Cow::Owned(StyleValueData::Keyword {
            keyword: keyword::INITIAL,
        }),
        Cow::Borrowed,
    )
}

fn text(value: &StyleValueData, mode: SerializationMode) -> TextSink {
    let mut sink = TextSink::new();
    serialize_style_value(&mut sink, value, mode);
    sink
}

fn write(sink: &mut TextSink, value: &StyleValueData, mode: SerializationMode) {
    serialize_style_value(sink, value, mode);
}

fn keyword_is(value: &StyleValueData, expected: u16) -> bool {
    matches!(value, StyleValueData::Keyword { keyword } if *keyword == expected)
}

fn layer_count(value: &StyleValueData) -> usize {
    match value {
        StyleValueData::ValueList { values, .. } => values.as_slice().len(),
        _ => 1,
    }
}

fn layer(value: &StyleValueData, index: usize) -> &StyleValueData {
    match value {
        StyleValueData::ValueList { values, .. } => values.as_slice()[index % values.as_slice().len()].data(),
        _ => value,
    }
}

fn write_background_position(sink: &mut TextSink, x: &StyleValueData, y: &StyleValueData, mode: SerializationMode) {
    let has_offset = |value: &StyleValueData| matches!(value, StyleValueData::Edge { has_edge: true, offset, .. } if offset.optional_data().is_some());
    if has_offset(y) && !matches!(x, StyleValueData::Edge { has_edge: true, .. }) {
        sink.push_ascii("left ");
    }
    write(sink, x, mode);
    sink.push_ascii(" ");
    if has_offset(x) && !matches!(y, StyleValueData::Edge { has_edge: true, .. }) {
        sink.push_ascii("top ");
    }
    write(sink, y, mode);
}

// https://drafts.csswg.org/css-grid-2/#placement-shorthands
// NB: Omitting the end line copies a lone <custom-ident>. Every other start line implies auto.
pub(super) fn can_omit_grid_line(start: &StyleValueData, end: &StyleValueData) -> bool {
    if is_custom_ident_placement(start) {
        start == end
    } else {
        matches!(end, StyleValueData::GridTrackPlacement(placement) if placement.kind == 0)
    }
}

pub(super) fn serialize(
    sink: &mut TextSink,
    whole: &StyleValueData,
    property: u16,
    mode: SerializationMode,
    default: impl Fn(&mut TextSink),
) {
    let get = |id| longhand(whole, id).expect("Shorthand style values retain their required longhands");
    let is_initial = |value: &StyleValueData, id| *value == *initial(id);
    match property {
        property_id::ANIMATION
        | property_id::TRANSITION
        | property_id::SCROLL_TIMELINE
        | property_id::VIEW_TIMELINE => {
            let StyleValueData::Shorthand(shorthand_payload) = whole else {
                unreachable!("Shorthand style values retain values of the expected type");
            };
            let ShorthandPayload { sub_properties, .. } = &**shorthand_payload;
            let reset_only = |id| {
                property == property_id::ANIMATION
                    && matches!(
                        id,
                        property_id::ANIMATION_TIMELINE
                            | property_id::ANIMATION_RANGE_START
                            | property_id::ANIMATION_RANGE_END
                    )
            };
            let required = |id| {
                (property == property_id::SCROLL_TIMELINE && id == property_id::SCROLL_TIMELINE_NAME)
                    || (property == property_id::VIEW_TIMELINE && id == property_id::VIEW_TIMELINE_NAME)
            };
            let ids = sub_properties.as_slice();
            let count = layer_count(get(*ids.first().expect("Shorthand style values contain longhands")));
            for &id in ids {
                let value = get(id);
                if reset_only(id) {
                    if !is_initial(value, id) {
                        return;
                    }
                } else if !matches!(value, StyleValueData::ValueList { .. }) || layer_count(value) != count {
                    return;
                }
            }
            let item_is_initial = |value: &StyleValueData, id| {
                if property == property_id::ANIMATION
                    && id == property_id::ANIMATION_DURATION
                    && matches!(value, StyleValueData::Time { value: 0.0, .. })
                {
                    return true;
                }
                *value == *layer(&initial(id), 0)
            };
            for entry in 0..count {
                if entry != 0 {
                    sink.push_ascii(", ");
                }
                let mut first = true;
                for (index, &id) in ids.iter().enumerate() {
                    if reset_only(id) {
                        continue;
                    }
                    let value = layer(get(id), entry);
                    let mut include = required(id) || !item_is_initial(value, id);
                    if !include {
                        for &other_id in &ids[index + 1..] {
                            if reset_only(other_id) {
                                continue;
                            }
                            let other = layer(get(other_id), entry);
                            if item_is_initial(other, other_id) {
                                continue;
                            }
                            let source = text(other, mode);
                            if parse(id, source.as_input()).is_some() {
                                include = true;
                                break;
                            }
                        }
                    }
                    if include {
                        if !first {
                            sink.push_ascii(" ");
                        }
                        write(sink, value, mode);
                        first = false;
                    }
                }
                if first {
                    sink.push_ascii(if property == property_id::ANIMATION {
                        "none"
                    } else if property == property_id::TRANSITION {
                        "all"
                    } else {
                        ""
                    });
                }
            }
        }
        // https://drafts.csswg.org/scroll-animations-1/#animation-range
        property_id::ANIMATION_RANGE => {
            let starts = get(property_id::ANIMATION_RANGE_START);
            let ends = get(property_id::ANIMATION_RANGE_END);
            let count = layer_count(starts);
            if layer_count(ends) != count {
                return;
            }
            for entry in 0..count {
                if entry != 0 {
                    sink.push_ascii(", ");
                }
                let start = layer(starts, entry);
                let end = layer(ends, entry);
                write(sink, start, mode);
                // The end is left out where the shorthand would set it from the start: to the start's range name at
                // 100%, or to normal, which a bare 100% is equivalent to.
                let implied_end = match crate::css::parser::value_parser::animation_range_edge_name(start) {
                    Some(name) => matches!(end, StyleValueData::Keyword { keyword } if *keyword == name),
                    None => matches!(
                        end,
                        StyleValueData::Keyword {
                            keyword: keyword::NORMAL
                        } | StyleValueData::Percentage { value: 100.0 }
                    ),
                };
                if !implied_end {
                    sink.push_ascii(" ");
                    write(sink, end, mode);
                }
            }
        }
        property_id::BACKGROUND_POSITION => {
            let x = get(property_id::BACKGROUND_POSITION_X);
            let y = get(property_id::BACKGROUND_POSITION_Y);
            // NB: Lists of different lengths repeat on their own, which the shorthand can't express.
            let count = layer_count(x);
            if layer_count(y) != count {
                return;
            }
            for index in 0..count {
                if index != 0 {
                    sink.push_ascii(", ");
                }
                write_background_position(sink, layer(x, index), layer(y, index), mode);
            }
        }
        property_id::BACKGROUND | property_id::MASK => {
            let background = property == property_id::BACKGROUND;
            // NB: The mask shorthand can only reset mask-border, so a mask-border of another value leaves it
            //     without a serialization.
            if !background
                && !text(get(property_id::MASK_BORDER), mode)
                    .content_equals(&text(&initial(property_id::MASK_BORDER), mode))
            {
                return;
            }
            let ids = if background {
                &[
                    property_id::BACKGROUND_IMAGE,
                    property_id::BACKGROUND_POSITION_X,
                    property_id::BACKGROUND_POSITION_Y,
                    property_id::BACKGROUND_SIZE,
                    property_id::BACKGROUND_REPEAT,
                    property_id::BACKGROUND_ATTACHMENT,
                    property_id::BACKGROUND_ORIGIN,
                    property_id::BACKGROUND_CLIP,
                    property_id::BACKGROUND_COLOR,
                ][..]
            } else {
                &[
                    property_id::MASK_IMAGE,
                    property_id::MASK_POSITION,
                    property_id::MASK_SIZE,
                    property_id::MASK_REPEAT,
                    property_id::MASK_ORIGIN,
                    property_id::MASK_CLIP,
                    property_id::MASK_COMPOSITE,
                    property_id::MASK_MODE,
                ][..]
            };
            let values = ids
                .iter()
                .map(|&id| {
                    if id == property_id::BACKGROUND_POSITION_X || id == property_id::BACKGROUND_POSITION_Y {
                        longhand(get(property_id::BACKGROUND_POSITION), id)
                            .expect("Shorthand style values retain their background-position longhands")
                    } else {
                        get(id)
                    }
                })
                .collect::<Vec<_>>();
            // NB: A computed background has the layers of its background-image, whatever the other lists hold.
            let count = values
                .iter()
                .take(if background && mode.is_resolved() {
                    1
                } else {
                    ids.len() - usize::from(background)
                })
                .map(|value| layer_count(value))
                .max()
                .unwrap_or(1);
            // NB: The lists of a computed background can be longer than its one layer.
            let value_is_whole = count == 1 && !(background && mode.is_resolved());
            let initials = ids.iter().map(|id| text(&initial(*id), mode)).collect::<Vec<_>>();
            for entry in 0..count {
                if entry != 0 {
                    sink.push_ascii(", ");
                }
                let texts = values
                    .iter()
                    .map(|value| text(if value_is_whole { value } else { layer(value, entry) }, mode))
                    .collect::<Vec<_>>();
                if background && mode.is_resolved() {
                    // NB: Computed backgrounds include every component, with the color on the last layer, in the
                    //     order: color image repeat attachment position-x position-y / size origin clip.
                    let mut first = true;
                    for index in [8, 0, 4, 5, 1, 2, 3, 6, 7] {
                        if index == 8 && entry + 1 != count {
                            continue;
                        }
                        if !first {
                            sink.push_ascii(if index == 3 { " / " } else { " " });
                        }
                        sink.push_sink(&texts[index]);
                        first = false;
                    }
                    continue;
                }
                let initial_at = |index: usize| texts[index].content_equals(&initials[index]);
                let mut first = true;
                for (index, &id) in ids.iter().enumerate() {
                    let omit = match id {
                        property_id::BACKGROUND_COLOR => entry + 1 != count || initial_at(index),
                        property_id::BACKGROUND_POSITION_X => initial_at(1) && initial_at(2) && initial_at(3),
                        property_id::BACKGROUND_POSITION_Y => true,
                        property_id::MASK_POSITION => initial_at(1) && initial_at(2),
                        property_id::BACKGROUND_ORIGIN | property_id::MASK_ORIGIN => {
                            initial_at(index)
                                && (initial_at(index + 1) || sink_is_ascii_str(&texts[index + 1], "no-clip"))
                        }
                        property_id::BACKGROUND_CLIP | property_id::MASK_CLIP => {
                            (initial_at(index - 1) && initial_at(index))
                                || texts[index].content_equals(&texts[index - 1])
                        }
                        _ => initial_at(index),
                    };
                    if omit {
                        continue;
                    }
                    if matches!(id, property_id::BACKGROUND_SIZE | property_id::MASK_SIZE) {
                        sink.push_ascii(" / ");
                    } else if !first {
                        sink.push_ascii(" ");
                    }
                    if id == property_id::BACKGROUND_POSITION_X {
                        write_background_position(sink, layer(values[1], entry), layer(values[2], entry), mode);
                    } else {
                        sink.push_sink(&texts[index]);
                    }
                    first = false;
                }
                if first {
                    sink.push_ascii("none");
                }
            }
        }
        property_id::BORDER => {
            if !text(get(property_id::BORDER_IMAGE), mode)
                .content_equals(&text(&initial(property_id::BORDER_IMAGE), mode))
            {
                return;
            }
            let mut first = true;
            for id in [
                property_id::BORDER_WIDTH,
                property_id::BORDER_STYLE,
                property_id::BORDER_COLOR,
            ] {
                let StyleValueData::Shorthand(shorthand_payload) = get(id) else {
                    unreachable!("Shorthand style values retain values of the expected type");
                };
                let ShorthandPayload { values, .. } = &**shorthand_payload;
                if !values
                    .as_slice()
                    .iter()
                    .all(|value| value.data() == values.as_slice()[0].data())
                {
                    return;
                }
            }
            for id in [
                property_id::BORDER_WIDTH,
                property_id::BORDER_STYLE,
                property_id::BORDER_COLOR,
            ] {
                let value = get(id);
                if is_initial(value, id) {
                    continue;
                }
                if !first {
                    sink.push_ascii(" ");
                }
                write(sink, value, mode);
                first = false;
            }
            if first {
                write(sink, get(property_id::BORDER_WIDTH), mode);
            }
        }
        property_id::FONT_SYNTHESIS => {
            let components = [
                (property_id::FONT_SYNTHESIS_WEIGHT, "weight"),
                (property_id::FONT_SYNTHESIS_STYLE, "style"),
                (property_id::FONT_SYNTHESIS_SMALL_CAPS, "small-caps"),
                (property_id::FONT_SYNTHESIS_POSITION, "position"),
            ];
            if components.iter().any(|(property, _)| {
                !keyword_is(get(*property), keyword::NONE) && !keyword_is(get(*property), keyword::AUTO)
            }) {
                return;
            }
            let mut first = true;
            for (property, name) in components {
                let value = get(property);
                if keyword_is(value, keyword::NONE) {
                    continue;
                }
                if !first {
                    sink.push_ascii(" ");
                }
                sink.push_ascii(name);
                first = false;
            }
            if first {
                sink.push_ascii("none");
            }
        }
        property_id::FONT_VARIANT => {
            let ids = [
                property_id::FONT_VARIANT_LIGATURES,
                property_id::FONT_VARIANT_CAPS,
                property_id::FONT_VARIANT_ALTERNATES,
                property_id::FONT_VARIANT_NUMERIC,
                property_id::FONT_VARIANT_EAST_ASIAN,
                property_id::FONT_VARIANT_POSITION,
                property_id::FONT_VARIANT_EMOJI,
            ];
            if keyword_is(get(ids[0]), keyword::NONE)
                && ids[1..]
                    .iter()
                    .any(|id| longhand(whole, *id).is_none_or(|value| !keyword_is(value, keyword::NORMAL)))
            {
                return;
            }
            let mut first = true;
            for id in ids {
                let value = get(id);
                if keyword_is(value, keyword::NORMAL) {
                    continue;
                }
                if !first {
                    sink.push_ascii(" ");
                }
                write(sink, value, mode);
                first = false;
            }
            if first {
                sink.push_ascii("normal");
            }
        }
        property_id::FONT => {
            for id in [
                property_id::FONT_FEATURE_SETTINGS,
                property_id::FONT_KERNING,
                property_id::FONT_LANGUAGE_OVERRIDE,
                property_id::FONT_OPTICAL_SIZING,
                property_id::FONT_VARIATION_SETTINGS,
                property_id::FONT_SIZE_ADJUST,
            ] {
                if !is_initial(get(id), id) {
                    return;
                }
            }
            let variant = text(get(property_id::FONT_VARIANT), mode);
            if ![
                "normal",
                "small-caps",
                "initial",
                "inherit",
                "unset",
                "revert",
                "revert-layer",
                "revert-rule",
            ]
            .iter()
            .any(|name| sink_is_ascii_str(&variant, name))
            {
                return;
            }
            let width = get(property_id::FONT_WIDTH);
            let width_keyword = match width {
                StyleValueData::Keyword { keyword: code }
                    if [
                        keyword::NORMAL,
                        keyword::ULTRA_CONDENSED,
                        keyword::EXTRA_CONDENSED,
                        keyword::CONDENSED,
                        keyword::SEMI_CONDENSED,
                        keyword::SEMI_EXPANDED,
                        keyword::EXPANDED,
                        keyword::EXTRA_EXPANDED,
                        keyword::ULTRA_EXPANDED,
                    ]
                    .contains(code) =>
                {
                    Some(*code)
                }
                _ => {
                    let percentage = match width {
                        StyleValueData::Percentage { value } => Some(*value),
                        StyleValueData::Calculated { .. } => {
                            crate::css::calc::resolve_calculated_percentage_without_context(width)
                        }
                        _ => None,
                    };
                    [
                        (50.0, keyword::ULTRA_CONDENSED),
                        (62.5, keyword::EXTRA_CONDENSED),
                        (75.0, keyword::CONDENSED),
                        (87.5, keyword::SEMI_CONDENSED),
                        (100.0, keyword::NORMAL),
                        (112.5, keyword::SEMI_EXPANDED),
                        (125.0, keyword::EXPANDED),
                        (150.0, keyword::EXTRA_EXPANDED),
                        (200.0, keyword::ULTRA_EXPANDED),
                    ]
                    .iter()
                    .find(|(value, _)| Some(*value) == percentage)
                    .map(|(_, code)| *code)
                }
            };
            let Some(width_keyword) = width_keyword else {
                return;
            };
            let mut first = true;
            for id in [
                property_id::FONT_STYLE,
                property_id::FONT_VARIANT,
                property_id::FONT_WEIGHT,
            ] {
                let value = text(get(id), mode);
                if sink_is_ascii_str(&value, "normal")
                    || (id == property_id::FONT_WEIGHT && sink_is_ascii_str(&value, "400"))
                {
                    continue;
                }
                if !first {
                    sink.push_ascii(" ");
                }
                sink.push_sink(&value);
                first = false;
            }
            if width_keyword != keyword::NORMAL {
                if !first {
                    sink.push_ascii(" ");
                }
                sink.push_ascii(keyword::NAMES[width_keyword as usize]);
                first = false;
            }
            if !first {
                sink.push_ascii(" ");
            }
            write(sink, get(property_id::FONT_SIZE), mode);
            if !keyword_is(get(property_id::LINE_HEIGHT), keyword::NORMAL) {
                sink.push_ascii(" / ");
                write(sink, get(property_id::LINE_HEIGHT), mode);
            }
            sink.push_ascii(" ");
            write(sink, get(property_id::FONT_FAMILY), mode);
        }
        property_id::GRID_AREA => {
            let values = [
                get(property_id::GRID_ROW_START),
                get(property_id::GRID_COLUMN_START),
                get(property_id::GRID_ROW_END),
                get(property_id::GRID_COLUMN_END),
            ];
            // https://drafts.csswg.org/css-grid-2/#propdef-grid-area
            // When grid-column-end is omitted, if grid-column-start is a <custom-ident>, grid-column-end is set to
            // that <custom-ident>; otherwise, it is set to auto.
            // When grid-row-end is omitted, if grid-row-start is a <custom-ident>, grid-row-end is set to that
            // <custom-ident>; otherwise, it is set to auto.
            // When grid-column-start is omitted, if grid-row-start is a <custom-ident>, all four longhands are set to
            // that value. Otherwise, it is set to auto.
            let is_value_when_omitted = |index: usize| {
                let start = values[index.saturating_sub(2)];
                can_omit_grid_line(start, values[index])
            };
            let count = (1..values.len())
                .rev()
                .find(|index| !is_value_when_omitted(*index))
                .map_or(1, |index| index + 1);
            for (index, value) in values[..count].iter().enumerate() {
                if index != 0 {
                    sink.push_ascii(" / ");
                }
                write(sink, value, mode);
            }
        }
        property_id::GRID | property_id::GRID_TEMPLATE => {
            use crate::css::style_value::GridTrackEntryKind;
            if property == property_id::GRID {
                let flow = get(property_id::GRID_AUTO_FLOW);
                let auto_rows = get(property_id::GRID_AUTO_ROWS);
                let auto_columns = get(property_id::GRID_AUTO_COLUMNS);
                if !is_initial(flow, property_id::GRID_AUTO_FLOW)
                    || !is_initial(auto_rows, property_id::GRID_AUTO_ROWS)
                    || !is_initial(auto_columns, property_id::GRID_AUTO_COLUMNS)
                {
                    let StyleValueData::GridAutoFlow { row, dense } = flow else {
                        unreachable!("Shorthand style values retain GridAutoFlow values for grid-auto-flow");
                    };
                    if !is_initial(get(property_id::GRID_TEMPLATE_AREAS), property_id::GRID_TEMPLATE_AREAS) {
                        return;
                    }
                    if *row
                        && is_initial(auto_columns, property_id::GRID_AUTO_COLUMNS)
                        && is_initial(get(property_id::GRID_TEMPLATE_ROWS), property_id::GRID_TEMPLATE_ROWS)
                    {
                        sink.push_ascii("auto-flow");
                        if *dense {
                            sink.push_ascii(" dense");
                        }
                        if !is_initial(auto_rows, property_id::GRID_AUTO_ROWS) {
                            sink.push_ascii(" ");
                            write(sink, auto_rows, mode);
                        }
                        sink.push_ascii(" / ");
                        write(sink, get(property_id::GRID_TEMPLATE_COLUMNS), mode);
                    } else if !*row
                        && is_initial(auto_rows, property_id::GRID_AUTO_ROWS)
                        && is_initial(
                            get(property_id::GRID_TEMPLATE_COLUMNS),
                            property_id::GRID_TEMPLATE_COLUMNS,
                        )
                    {
                        write(sink, get(property_id::GRID_TEMPLATE_ROWS), mode);
                        sink.push_ascii(" / auto-flow");
                        if *dense {
                            sink.push_ascii(" dense");
                        }
                        if !is_initial(auto_columns, property_id::GRID_AUTO_COLUMNS) {
                            sink.push_ascii(" ");
                            write(sink, auto_columns, mode);
                        }
                    }
                    return;
                }
            }
            let (
                StyleValueData::GridTemplateArea(grid_template_area_payload_1),
                StyleValueData::GridTrackSizeList(grid_track_size_list_payload_1),
                StyleValueData::GridTrackSizeList(grid_track_size_list_payload_2),
            ) = (
                get(property_id::GRID_TEMPLATE_AREAS),
                get(property_id::GRID_TEMPLATE_ROWS),
                get(property_id::GRID_TEMPLATE_COLUMNS),
            )
            else {
                default(sink);
                return;
            };
            let GridTemplateAreaPayload {
                grid_areas,
                row_count,
                column_count,
            } = &**grid_template_area_payload_1;
            let GridTrackSizeListPayload {
                is_subgrid: rows_subgrid,
                entries: rows,
                ..
            } = &**grid_track_size_list_payload_1;
            let GridTrackSizeListPayload {
                is_subgrid: columns_subgrid,
                entries: columns,
                ..
            } = &**grid_track_size_list_payload_2;

            let rows = rows.as_slice();
            let columns = columns.as_slice();
            if *row_count == 0 {
                if rows.is_empty() && columns.is_empty() && !*rows_subgrid && !*columns_subgrid {
                    sink.push_ascii("none");
                    return;
                }
                serialize_grid_track_size_list(sink, *rows_subgrid, rows, mode);
                sink.push_ascii(" / ");
                serialize_grid_track_size_list(sink, *columns_subgrid, columns, mode);
                return;
            }
            if *rows_subgrid
                || *columns_subgrid
                || rows
                    .iter()
                    .chain(columns)
                    .any(|entry| matches!(entry.kind, GridTrackEntryKind::Repeat))
                || rows
                    .iter()
                    .filter(|entry| matches!(entry.kind, GridTrackEntryKind::Size | GridTrackEntryKind::MinMax))
                    .count()
                    != *row_count
            {
                return;
            }
            let mut row_index = 0;
            let mut row_text = TextSink::new();
            for (index, entry) in rows.iter().enumerate() {
                match entry.kind {
                    GridTrackEntryKind::LineNames => {
                        if index != 0 {
                            row_text.push_ascii(" ");
                        }
                        serialize_grid_track_size_list(&mut row_text, false, std::slice::from_ref(entry), mode);
                    }
                    GridTrackEntryKind::Size | GridTrackEntryKind::MinMax => {
                        if !row_text.is_empty() {
                            row_text.push_ascii(" ");
                        }
                        row_text.push_ascii("\"");
                        for column in 0..*column_count {
                            if column != 0 {
                                row_text.push_ascii(" ");
                            }
                            match grid_areas
                                .as_slice()
                                .iter()
                                .find(|area| area.covers_cell(row_index, column))
                            {
                                Some(area) => with_fly_string_units(area.name(), |units| {
                                    push_units_raw(&mut row_text, &units);
                                }),
                                None => row_text.push_ascii("."),
                            }
                        }
                        row_text.push_ascii("\"");
                        let mut size = TextSink::new();
                        serialize_grid_track_size_list(&mut size, false, std::slice::from_ref(entry), mode);
                        if !sink_is_ascii_str(&size, "auto") {
                            row_text.push_ascii(" ");
                            row_text.push_sink(&size);
                        }
                        row_index += 1;
                    }
                    GridTrackEntryKind::Repeat => unreachable!(),
                }
            }
            sink.push_sink(&row_text);
            if !columns.is_empty() {
                sink.push_ascii(" / ");
                serialize_grid_track_size_list(sink, false, columns, mode);
            }
        }
        _ => unreachable!(),
    }
}
