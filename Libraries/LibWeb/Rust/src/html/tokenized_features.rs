/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The features argument of window.open().

use ak::{Utf16String, Utf16StringUnits};
use indexmap::IndexMap;
use smallvec::SmallVec;

use crate::html::microsyntaxes::parse_integer_digits;
use libwebcommon_rust::infra::character_types::is_ascii_whitespace;

/// The ordered map that tokenizing the features argument returns.
#[derive(Default)]
pub struct TokenizedFeatures(IndexMap<Utf16String, Utf16String>);

impl TokenizedFeatures {
    pub fn get(&self, name: &str) -> Option<&Utf16String> {
        self.0.get(&Utf16String::from_utf8(name))
    }

    pub fn remove(&mut self, name: &str) {
        self.0.shift_remove(&Utf16String::from_utf8(name));
    }
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#feature-separator
fn is_feature_separator(unit: u16) -> bool {
    is_ascii_whitespace(unit) || unit == u16::from(b'=') || unit == u16::from(b',')
}

/// The code units of `units`, converted to ASCII lowercase.
fn ascii_lowercase<T: Copy + Into<u16>>(units: &[T]) -> SmallVec<[u16; 32]> {
    units
        .iter()
        .map(|&unit| {
            let unit = unit.into();
            if (u16::from(b'A')..=u16::from(b'Z')).contains(&unit) {
                unit + 0x20
            } else {
                unit
            }
        })
        .collect()
}

/// Whether `units` are the code units of `ascii`.
fn units_are<T: Copy + Into<u16>>(units: &[T], ascii: &str) -> bool {
    units.len() == ascii.len()
        && units
            .iter()
            .zip(ascii.bytes())
            .all(|(&unit, byte)| unit.into() == u16::from(byte))
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#normalizing-the-feature-name
fn normalize_feature_name(name: &[u16]) -> Option<&'static str> {
    // For legacy reasons, there are some aliases of some feature names. To normalize a feature name name, switch on
    // name:
    // NB: An alias is answered as the name it stands for, and anything else as none, which leaves name as it is.
    if units_are(name, "screenx") {
        // "screenx": Return "left".
        Some("left")
    } else if units_are(name, "screeny") {
        // "screeny": Return "top".
        Some("top")
    } else if units_are(name, "innerwidth") {
        // "innerwidth": Return "width".
        Some("width")
    } else if units_are(name, "innerheight") {
        // "innerheight": Return "height".
        Some("height")
    } else {
        // Anything else: Return name.
        None
    }
}

/// Collects a sequence of code points that match `predicate` from `features` given `position`.
/// https://infra.spec.whatwg.org/#collect-a-sequence-of-code-points
fn collect_while<'a, T: Copy + Into<u16>>(
    features: &'a [T],
    position: &mut usize,
    predicate: impl Fn(u16) -> bool,
) -> &'a [T] {
    let start = *position;
    while *position < features.len() && predicate(features[*position].into()) {
        *position += 1;
    }
    &features[start..*position]
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-window-open-features-tokenize
pub fn tokenize_open_features(features: &Utf16String) -> TokenizedFeatures {
    match features.as_units() {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => tokenize_open_features_units(units),
        Utf16StringUnits::Utf16(units) => tokenize_open_features_units(units),
    }
}

fn tokenize_open_features_units<T: Copy + Into<u16>>(features: &[T]) -> TokenizedFeatures {
    let unit_at = |position: usize| features[position].into();

    // 1. Let tokenizedFeatures be a new ordered map.
    let mut tokenized_features = TokenizedFeatures::default();

    // 2. Let position point at the first code point of features.
    let mut position = 0;

    // 3. While position is not past the end of features:
    while position < features.len() {
        // 1. Let name be the empty string.
        // 2. Let value be the empty string.
        let mut value = SmallVec::<[u16; 32]>::new();

        // 3. Collect a sequence of code points that are feature separators from features given position. This skips
        //    past leading separators before the name.
        collect_while(features, &mut position, is_feature_separator);

        // 4. Collect a sequence of code points that are not feature separators from features given position. Set name
        //    to the collected characters, converted to ASCII lowercase.
        let name = ascii_lowercase(collect_while(features, &mut position, |unit| {
            !is_feature_separator(unit)
        }));

        // 5. Set name to the result of normalizing the feature name name.
        let normalized_name = normalize_feature_name(&name);

        // 6. While position is not past the end of features and the code point at position in features is not U+003D
        //    (=):
        //    1. If the code point at position in features is U+002C (,), or if it is not a feature separator, then
        //       break.
        //    2. Advance position by 1.
        collect_while(features, &mut position, is_ascii_whitespace);

        // 7. If the code point at position in features is a feature separator:
        if position < features.len() && is_feature_separator(unit_at(position)) {
            // 1. While position is not past the end of features and the code point at position in features is a
            //    feature separator:
            //    1. If the code point at position in features is U+002C (,), then break.
            //    2. Advance position by 1.
            collect_while(features, &mut position, |unit| {
                is_ascii_whitespace(unit) || unit == u16::from(b'=')
            });

            // 2. Collect a sequence of code points that are not feature separators code points from features given
            //    position. Set value to the collected code points, converted to ASCII lowercase.
            value = ascii_lowercase(collect_while(features, &mut position, |unit| {
                !is_feature_separator(unit)
            }));
        }

        // 8. If name is not the empty string, then set tokenizedFeatures[name] to value.
        let name = match normalized_name {
            Some(normalized_name) => Utf16String::from_utf8(normalized_name),
            None if name.is_empty() => continue,
            None => Utf16String::from_utf16(&name),
        };
        tokenized_features.0.insert(name, Utf16String::from_utf16(&value));
    }

    // 4. Return tokenizedFeatures.
    tokenized_features
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-window-open-features-parse-boolean
pub fn parse_boolean_feature(value: &Utf16String) -> bool {
    match value.as_units() {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => parse_boolean_feature_units(units),
        Utf16StringUnits::Utf16(units) => parse_boolean_feature_units(units),
    }
}

fn parse_boolean_feature_units<T: Copy + Into<u16>>(value: &[T]) -> bool {
    // 1. If value is the empty string, then return true.
    if value.is_empty() {
        return true;
    }

    // 2. If value is "yes", then return true.
    if units_are(value, "yes") {
        return true;
    }

    // 3. If value is "true", then return true.
    if units_are(value, "true") {
        return true;
    }

    // 4. Let parsed be the result of parsing value as an integer.
    // NB: The integer can be arbitrarily large, so only its digits are looked at, which are nonzero if any of them is.
    let parsed = parse_integer_digits(value);

    // 5. If parsed is an error, then set it to 0.
    // 6. Return false if parsed is 0, and true otherwise.
    parsed.is_some_and(|digits| {
        digits
            .iter()
            .any(|&unit| !matches!(Into::<u16>::into(unit), 0x30 | 0x2D | 0x2B))
    })
}

/// https://html.spec.whatwg.org/multipage/window-object.html#popup-window-is-requested
pub fn check_if_a_popup_window_is_requested(tokenized_features: &TokenizedFeatures) -> bool {
    // 1. If tokenizedFeatures is empty, then return false.
    if tokenized_features.0.is_empty() {
        return false;
    }

    // 2. If tokenizedFeatures["popup"] exists, then return the result of parsing tokenizedFeatures["popup"] as a
    //    boolean feature.
    if let Some(popup) = tokenized_features.get("popup") {
        return parse_boolean_feature(popup);
    }

    // https://html.spec.whatwg.org/multipage/window-object.html#window-feature-is-set
    let check_if_a_window_feature_is_set = |feature_name: &str, default_value: bool| {
        // 1. If tokenizedFeatures[featureName] exists, then return the result of parsing tokenizedFeatures[featureName]
        //    as a boolean feature.
        if let Some(value) = tokenized_features.get(feature_name) {
            return parse_boolean_feature(value);
        }

        // 2. Return defaultValue.
        default_value
    };

    // 3. Let location be the result of checking if a window feature is set, given tokenizedFeatures, "location", and
    //    false.
    let location = check_if_a_window_feature_is_set("location", false);

    // 4. Let toolbar be the result of checking if a window feature is set, given tokenizedFeatures, "toolbar", and
    //    false.
    let toolbar = check_if_a_window_feature_is_set("toolbar", false);

    // 5. If location and toolbar are both false, then return true.
    if !location && !toolbar {
        return true;
    }

    // 6. Let menubar be the result of checking if a window feature is set, given tokenizedFeatures, menubar", and
    //    false.
    let menubar = check_if_a_window_feature_is_set("menubar", false);

    // 7. If menubar is false, then return true.
    if !menubar {
        return true;
    }

    // 8. Let resizable be the result of checking if a window feature is set, given tokenizedFeatures, "resizable",
    //    and true.
    let resizable = check_if_a_window_feature_is_set("resizable", true);

    // 9. If resizable is false, then return true.
    if !resizable {
        return true;
    }

    // 10. Let scrollbars be the result of checking if a window feature is set, given tokenizedFeatures, "scrollbars",
    //     and false.
    let scrollbars = check_if_a_window_feature_is_set("scrollbars", false);

    // 11. If scrollbars is false, then return true.
    if !scrollbars {
        return true;
    }

    // 12. Let status be the result of checking if a window feature is set, given tokenizedFeatures, "status", and
    //     false.
    let status = check_if_a_window_feature_is_set("status", false);

    // 13. If status is false, then return true.
    if !status {
        return true;
    }

    // 14. Return false.
    false
}
