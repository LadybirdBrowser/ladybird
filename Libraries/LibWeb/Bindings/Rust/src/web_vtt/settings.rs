/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The settings of WebVTT cues and regions, https://w3c.github.io/webvtt/#region-settings-parsing and
//! https://w3c.github.io/webvtt/#cue-timings-and-settings-parsing

use ak::Utf16String;
use ak::character_types::is_ascii_digit;
use libwebcommon_rust::infra::character_types::is_ascii_whitespace;

use super::vtt_cue::{
    AlignSetting, AutoKeyword, LineAlignSetting, LineAndPositionSetting, PositionAlignSetting, WritingDirection,
};
use super::vtt_region::ScrollSetting;

const COLON: u16 = b':' as u16;
const COMMA: u16 = b',' as u16;
const FULL_STOP: u16 = b'.' as u16;
const HYPHEN_MINUS: u16 = b'-' as u16;
const PERCENT_SIGN: u16 = b'%' as u16;

/// A region that the parser collected, which LibWeb creates a VTTRegion for.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ParsedRegion {
    pub(crate) identifier: Utf16String,
    pub(crate) width: f64,
    pub(crate) lines: u32,
    pub(crate) anchor: (f64, f64),
    pub(crate) viewport_anchor: (f64, f64),
    pub(crate) scroll: ScrollSetting,
}

impl Default for ParsedRegion {
    fn default() -> Self {
        // https://w3c.github.io/webvtt/#collect-a-webvtt-block
        // 1. Region creation: Let region be a new WebVTT region.
        Self {
            // 2. Let region's identifier be the empty string.
            identifier: Utf16String::default(),
            // 3. Let region's width be 100.
            width: 100.0,
            // 4. Let region's lines be 3.
            lines: 3,
            // 5. Let region's anchor point be (0,100).
            anchor: (0.0, 100.0),
            // 6. Let region's viewport anchor point be (0,100).
            viewport_anchor: (0.0, 100.0),
            // 7. Let region's scroll value be none.
            scroll: ScrollSetting::Empty,
        }
    }
}

/// The settings of a cue that the parser collected.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CueSettings {
    /// The index of the region of the cue in the regions of the file.
    pub(crate) region: Option<usize>,
    pub(crate) writing_direction: WritingDirection,
    pub(crate) snap_to_lines: bool,
    pub(crate) line: LineAndPositionSetting,
    pub(crate) line_alignment: LineAlignSetting,
    pub(crate) position: LineAndPositionSetting,
    pub(crate) position_alignment: PositionAlignSetting,
    pub(crate) size: f64,
    pub(crate) text_alignment: AlignSetting,
}

impl Default for CueSettings {
    fn default() -> Self {
        Self {
            region: None,
            writing_direction: WritingDirection::Horizontal,
            snap_to_lines: true,
            line: LineAndPositionSetting::AutoKeyword(AutoKeyword::Auto),
            line_alignment: LineAlignSetting::Start,
            position: LineAndPositionSetting::AutoKeyword(AutoKeyword::Auto),
            position_alignment: PositionAlignSetting::Auto,
            size: 100.0,
            text_alignment: AlignSetting::Center,
        }
    }
}

fn is(value: &[u16], string: &str) -> bool {
    value.iter().copied().eq(string.encode_utf16())
}

/// The parts of `value` before and after the first `separator` in it, if there is one.
fn split_at_first(value: &[u16], separator: u16) -> Option<(&[u16], &[u16])> {
    let index = value.iter().position(|&code_unit| code_unit == separator)?;
    Some((&value[..index], &value[index + 1..]))
}

/// The names and values of the settings in `input`.
fn split_settings(input: &[u16]) -> impl Iterator<Item = (&[u16], &[u16])> {
    // 1. Let settings be the result of splitting input on spaces.
    // 2. For each token setting in the list settings, run the following substeps:
    input
        .split(|&code_unit| is_ascii_whitespace(code_unit))
        // 1. If setting does not contain a U+003A COLON character (:), or if the first U+003A COLON character (:) in
        //    setting is either the first or last character of setting, then jump to the step labeled next setting.
        // 2. Let name be the leading substring of setting up to and excluding the first U+003A COLON character (:) in
        //    that string.
        // 3. Let value be the trailing substring of setting starting from the character immediately after the first
        //    U+003A COLON character (:) in that string.
        .filter_map(|setting| split_at_first(setting, COLON))
        .filter(|(name, value)| !name.is_empty() && !value.is_empty())
}

/// The number that `input` is, if it has nothing but ASCII digits, and a U+002E FULL STOP character (.) between two of
/// them at most.
fn parse_a_non_negative_number(input: &[u16]) -> Option<f64> {
    let is_digits = |digits: &[u16]| !digits.is_empty() && digits.iter().all(|&digit| is_ascii_digit(digit.into()));
    let is_number = match split_at_first(input, FULL_STOP) {
        Some((integer, fraction)) => is_digits(integer) && is_digits(fraction),
        None => is_digits(input),
    };
    if !is_number {
        return None;
    }
    let number: f64 = String::from_utf16(input).ok()?.parse().ok()?;
    number.is_finite().then_some(number)
}

// https://w3c.github.io/webvtt/#parse-a-percentage-string
fn parse_a_percentage_string(input: &[u16]) -> Option<f64> {
    // 1. Let input be the string being parsed.
    // 2. If input does not match the syntax for a WebVTT percentage, then fail.
    // 3. Remove the last character from input.
    let input = input.strip_suffix(&[PERCENT_SIGN])?;

    // 4. Let percentage be the result of parsing input using the rules for parsing floating-point number values.
    let percentage = parse_a_non_negative_number(input)?;

    // 5. If percentage is an error, is less than 0, or is greater than 100, then fail.
    // 6. Return percentage.
    (percentage <= 100.0).then_some(percentage)
}

/// The two percentages in `value`, which a U+002C COMMA character (,) separates.
fn parse_an_anchor(value: &[u16]) -> Option<(f64, f64)> {
    let (x, y) = split_at_first(value, COMMA)?;
    Some((parse_a_percentage_string(x)?, parse_a_percentage_string(y)?))
}

// https://w3c.github.io/webvtt/#collect-webvtt-region-settings
pub(super) fn collect_webvtt_region_settings(input: &[u16], region: &mut ParsedRegion) {
    for (name, value) in split_settings(input) {
        // 4. Run the appropriate substeps that apply for the value of name, as follows:

        // If name is a case-sensitive match for "id"
        if is(name, "id") {
            // Let region's identifier be value.
            region.identifier = Utf16String::from_utf16(value);
        }
        // Otherwise if name is a case-sensitive match for "width"
        else if is(name, "width") {
            // If parse a percentage string from value returns a percentage, let region's WebVTT region width be
            // percentage.
            if let Some(percentage) = parse_a_percentage_string(value) {
                region.width = percentage;
            }
        }
        // Otherwise if name is a case-sensitive match for "lines"
        else if is(name, "lines") {
            // 1. If value contains any characters other than ASCII digits, then jump to the step labeled next setting.
            if !value.iter().all(|&code_unit| is_ascii_digit(code_unit.into())) {
                continue;
            }

            // 2. Interpret value as an integer, and let number be that number.
            // 3. Let region's WebVTT region lines be number.
            region.lines = value.iter().fold(0, |lines: u32, &digit| {
                lines
                    .saturating_mul(10)
                    .saturating_add(u32::from(digit - u16::from(b'0')))
            });
        }
        // Otherwise if name is a case-sensitive match for "regionanchor"
        else if is(name, "regionanchor") {
            if let Some(anchor) = parse_an_anchor(value) {
                region.anchor = anchor;
            }
        }
        // Otherwise if name is a case-sensitive match for "viewportanchor"
        else if is(name, "viewportanchor") {
            if let Some(anchor) = parse_an_anchor(value) {
                region.viewport_anchor = anchor;
            }
        }
        // Otherwise if name is a case-sensitive match for "scroll"
        else if is(name, "scroll") {
            // 1. If value is a case-sensitive match for the string "up", then let region's scroll value be up.
            if is(value, "up") {
                region.scroll = ScrollSetting::Up;
            }
        }
    }
}

/// The number of a `line` setting without its alignment.
fn parse_a_line_position(line_position: &[u16]) -> Option<f64> {
    // 4. If the last character in linepos is a U+0025 PERCENT SIGN character (%)
    //    If parse a percentage string from linepos doesn't fail, let number be the returned percentage, otherwise jump
    //    to the step labeled next setting.
    if line_position.last() == Some(&PERCENT_SIGN) {
        return parse_a_percentage_string(line_position);
    }

    // Otherwise
    // 1. If linepos contains any characters other than U+002D HYPHEN-MINUS characters (-), ASCII digits, and U+002E DOT
    //    character (.), then jump to the step labeled next setting.
    // 2. If any character in linepos other than the first character is a U+002D HYPHEN-MINUS character (-), then jump to
    //    the step labeled next setting.
    // 3. If there are more than one U+002E DOT characters (.), then jump to the step labeled next setting.
    // 4. If there is a U+002E DOT character (.) and the character before or the character after is not an ASCII digit,
    //    or if the U+002E DOT character (.) is the first or the last character, then jump to the step labeled next
    //    setting.
    // 5. Let number be the result of parsing linepos using the rules for parsing floating-point number values.
    // 6. If number is an error, then jump to the step labeled next setting.
    match line_position.strip_prefix(&[HYPHEN_MINUS]) {
        // NB: The rules for parsing floating-point number values don't return -0.
        Some(magnitude) => parse_a_non_negative_number(magnitude).map(|number| 0.0 - number),
        None => parse_a_non_negative_number(line_position),
    }
}

// https://w3c.github.io/webvtt/#parse-the-webvtt-cue-settings
pub(super) fn parse_the_webvtt_cue_settings(input: &[u16], regions: &[ParsedRegion]) -> CueSettings {
    let mut cue = CueSettings::default();
    for (name, value) in split_settings(input) {
        // 4. Run the appropriate substeps that apply for the value of name, as follows:

        // If name is a case-sensitive match for "region"
        if is(name, "region") {
            // 1. Let cue's WebVTT cue region be the last WebVTT region in regions whose WebVTT region identifier is
            //    value, if any, or null otherwise.
            let identifier = Utf16String::from_utf16(value);
            cue.region = regions.iter().rposition(|region| region.identifier == identifier);
        }
        // If name is a case-sensitive match for "vertical"
        else if is(name, "vertical") {
            // 1. If value is a case-sensitive match for the string "rl", then let cue's WebVTT cue writing direction be
            //    vertical growing left.
            if is(value, "rl") {
                cue.writing_direction = WritingDirection::VerticalGrowingLeft;
            }
            // 2. Otherwise, if value is a case-sensitive match for the string "lr", then let cue's WebVTT cue writing
            //    direction be vertical growing right.
            else if is(value, "lr") {
                cue.writing_direction = WritingDirection::VerticalGrowingRight;
            }

            // 3. If cue's WebVTT cue writing direction is not horizontal, let cue's WebVTT cue region be null (there
            //    are no vertical regions).
            if cue.writing_direction != WritingDirection::Horizontal {
                cue.region = None;
            }
        }
        // If name is a case-sensitive match for "line"
        else if is(name, "line") {
            // 1. If value contains a U+002C COMMA character (,), then let linepos be the leading substring of value up
            //    to and excluding the first U+002C COMMA character (,) in that string and let linealign be the trailing
            //    substring of value starting from the character immediately after the first U+002C COMMA character (,)
            //    in that string.
            // 2. Otherwise let linepos be the full value string and linealign be null.
            let (line_position, line_alignment) = match split_at_first(value, COMMA) {
                Some((line_position, line_alignment)) => (line_position, Some(line_alignment)),
                None => (value, None),
            };

            // 3. If linepos does not contain at least one ASCII digit, then jump to the step labeled next setting.
            // NB: Nor would it be a number then.
            let Some(number) = parse_a_line_position(line_position) else {
                continue;
            };

            // 5. If linealign is a case-sensitive match for the string "start", then let cue's WebVTT cue line
            //    alignment be start alignment.
            // 6. Otherwise, if linealign is a case-sensitive match for the string "center", then let cue's WebVTT cue
            //    line alignment be center alignment.
            // 7. Otherwise, if linealign is a case-sensitive match for the string "end", then let cue's WebVTT cue line
            //    alignment be end alignment.
            // 8. Otherwise, if linealign is not null, then jump to the step labeled next setting.
            match line_alignment {
                Some(alignment) if is(alignment, "start") => cue.line_alignment = LineAlignSetting::Start,
                Some(alignment) if is(alignment, "center") => cue.line_alignment = LineAlignSetting::Center,
                Some(alignment) if is(alignment, "end") => cue.line_alignment = LineAlignSetting::End,
                Some(_) => continue,
                None => {}
            }

            // 9. Let cue's WebVTT cue line be number.
            cue.line = LineAndPositionSetting::Double(number);

            // 10. If the last character in linepos is a U+0025 PERCENT SIGN character (%), then let cue's WebVTT cue
            //     snap-to-lines flag be false. Otherwise, let it be true.
            cue.snap_to_lines = line_position.last() != Some(&PERCENT_SIGN);

            // 11. If cue's WebVTT cue line is not auto, let cue's WebVTT cue region be null (the cue has been
            //     explicitly positioned with a line offset and thus drops out of the region).
            cue.region = None;
        }
        // If name is a case-sensitive match for "position"
        else if is(name, "position") {
            // 1. If value contains a U+002C COMMA character (,), then let colpos be the leading substring of value up to
            //    and excluding the first U+002C COMMA character (,) in that string and let colalign be the trailing
            //    substring of value starting from the character immediately after the first U+002C COMMA character (,)
            //    in that string.
            // 2. Otherwise let colpos be the full value string and colalign be null.
            let (column_position, column_alignment) = match split_at_first(value, COMMA) {
                Some((column_position, column_alignment)) => (column_position, Some(column_alignment)),
                None => (value, None),
            };

            // 3. If parse a percentage string from colpos doesn't fail, let number be the returned percentage,
            //    otherwise jump to the step labeled next setting (position's value remains the special value auto).
            let Some(number) = parse_a_percentage_string(column_position) else {
                continue;
            };

            // 4. If colalign is a case-sensitive match for the string "line-left", then let cue's WebVTT cue position
            //    alignment be line-left alignment.
            // 5. Otherwise, if colalign is a case-sensitive match for the string "center", then let cue's WebVTT cue
            //    position alignment be center alignment.
            // 6. Otherwise, if colalign is a case-sensitive match for the string "line-right", then let cue's WebVTT cue
            //    position alignment be line-right alignment.
            // 7. Otherwise, if colalign is not null, then jump to the step labeled next setting.
            match column_alignment {
                Some(alignment) if is(alignment, "line-left") => {
                    cue.position_alignment = PositionAlignSetting::LineLeft;
                }
                Some(alignment) if is(alignment, "center") => cue.position_alignment = PositionAlignSetting::Center,
                Some(alignment) if is(alignment, "line-right") => {
                    cue.position_alignment = PositionAlignSetting::LineRight;
                }
                Some(_) => continue,
                None => {}
            }

            // 8. Let cue's position be number.
            cue.position = LineAndPositionSetting::Double(number);
        }
        // If name is a case-sensitive match for "size"
        else if is(name, "size") {
            // 1. If parse a percentage string from value doesn't fail, let number be the returned percentage, otherwise
            //    jump to the step labeled next setting.
            let Some(number) = parse_a_percentage_string(value) else {
                continue;
            };

            // 2. Let cue's WebVTT cue size be number.
            cue.size = number;

            // 3. If cue's WebVTT cue size is not 100, let cue's WebVTT cue region be null (the cue has been explicitly
            //    sized and thus drops out of the region).
            if number != 100.0 {
                cue.region = None;
            }
        }
        // If name is a case-sensitive match for "align"
        else if is(name, "align") {
            // 1. If value is a case-sensitive match for the string "start", then let cue's WebVTT cue text alignment be
            //    start alignment.
            if is(value, "start") {
                cue.text_alignment = AlignSetting::Start;
            }
            // 2. If value is a case-sensitive match for the string "center", then let cue's WebVTT cue text alignment be
            //    center alignment.
            else if is(value, "center") {
                cue.text_alignment = AlignSetting::Center;
            }
            // 3. If value is a case-sensitive match for the string "end", then let cue's WebVTT cue text alignment be
            //    end alignment.
            else if is(value, "end") {
                cue.text_alignment = AlignSetting::End;
            }
            // 4. If value is a case-sensitive match for the string "left", then let cue's WebVTT cue text alignment be
            //    left alignment.
            else if is(value, "left") {
                cue.text_alignment = AlignSetting::Left;
            }
            // 5. If value is a case-sensitive match for the string "right", then let cue's WebVTT cue text alignment be
            //    right alignment.
            else if is(value, "right") {
                cue.text_alignment = AlignSetting::Right;
            }
        }
    }
    cue
}
