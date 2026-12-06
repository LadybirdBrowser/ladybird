/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The features argument of window.open(): tokenizing it into the map C++ keeps, parsing a boolean feature, and
//! checking if a popup window is requested by the features in that map.

use core::ffi::c_void;

use ak::Utf16StringUnits;
use smallvec::SmallVec;

use crate::dom::character_data::units_of_view;
use crate::dom::strings::BorrowedString;
use crate::html::microsyntaxes::parse_integer_digits;
use libwebcommon_rust::infra::character_types::is_ascii_whitespace;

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
fn tokenize_open_features<T: Copy + Into<u16>>(features: &[T], mut set: impl FnMut(ak::Utf16String, ak::Utf16String)) {
    let unit_at = |position: usize| features[position].into();

    // 1. Let tokenizedFeatures be a new ordered map.
    // NB: C++ keeps the map, and `set` sets an entry of it.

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
            Some(normalized_name) => ak::Utf16String::from_utf8(normalized_name),
            None if name.is_empty() => continue,
            None => ak::Utf16String::from_utf16(&name),
        };
        set(name, ak::Utf16String::from_utf16(&value));
    }

    // 4. Return tokenizedFeatures.
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-window-open-features-parse-boolean
fn parse_boolean_feature<T: Copy + Into<u16>>(value: &[T]) -> bool {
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

fn parse_boolean_feature_units(value: Utf16StringUnits<'_>) -> bool {
    match value {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => parse_boolean_feature(units),
        Utf16StringUnits::Utf16(units) => parse_boolean_feature(units),
    }
}

/// https://html.spec.whatwg.org/multipage/window-object.html#popup-window-is-requested
fn check_if_a_popup_window_is_requested(is_empty: bool, feature: impl Fn(&str) -> Option<BorrowedString>) -> bool {
    // 1. If tokenizedFeatures is empty, then return false.
    if is_empty {
        return false;
    }

    // 2. If tokenizedFeatures["popup"] exists, then return the result of parsing tokenizedFeatures["popup"] as a
    //    boolean feature.
    if let Some(popup) = feature("popup") {
        return parse_boolean_feature_units(popup.units());
    }

    // https://html.spec.whatwg.org/multipage/window-object.html#window-feature-is-set
    let check_if_a_window_feature_is_set = |feature_name: &str, default_value: bool| {
        // 1. If tokenizedFeatures[featureName] exists, then return the result of parsing tokenizedFeatures[featureName]
        //    as a boolean feature.
        if let Some(value) = feature(feature_name) {
            return parse_boolean_feature_units(value.units());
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

/// Tokenizes the features C++ passes as `latin1` or `utf16`, and hands each entry of the map to `set`, which takes the
/// name and the value it is handed.
/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-window-open-features-tokenize
///
/// # Safety
///
/// `latin1` or `utf16` must point at `length` code units of a string that stays alive for the call, and `set` must
/// take the strings it is handed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_tokenize_open_features(
    latin1: *const u8,
    utf16: *const u16,
    length: usize,
    tokenized_features: *mut c_void,
    set: unsafe extern "C" fn(tokenized_features: *mut c_void, name: usize, value: usize),
) {
    let set = |name: ak::Utf16String, value: ak::Utf16String| {
        // SAFETY: Guaranteed by the caller, which takes the strings.
        unsafe { set(tokenized_features, name.into_raw(), value.into_raw()) };
    };
    // SAFETY: Guaranteed by the caller.
    match unsafe { units_of_view(latin1, utf16, length) } {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => tokenize_open_features(units, set),
        Utf16StringUnits::Utf16(units) => tokenize_open_features(units, set),
    }
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-window-open-features-parse-boolean
///
/// # Safety
///
/// `latin1` or `utf16` must point at `length` code units of a string that stays alive for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_parse_boolean_feature(latin1: *const u8, utf16: *const u16, length: usize) -> bool {
    // SAFETY: Guaranteed by the caller.
    parse_boolean_feature_units(unsafe { units_of_view(latin1, utf16, length) })
}

/// Checks if a popup window is requested by the features of the map C++ keeps, which is empty where `is_empty` says
/// so, and from which `get` reads the raw word of the value of the feature named by `name_length` ASCII bytes at
/// `name`, if it exists.
/// https://html.spec.whatwg.org/multipage/window-object.html#popup-window-is-requested
///
/// # Safety
///
/// `get` must answer the raw words of strings the map keeps alive for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_check_if_a_popup_window_is_requested(
    tokenized_features: *const c_void,
    is_empty: bool,
    get: unsafe extern "C" fn(
        tokenized_features: *const c_void,
        name: *const u8,
        name_length: usize,
        value: &mut usize,
    ) -> bool,
) -> bool {
    check_if_a_popup_window_is_requested(is_empty, |name| {
        let mut value = 0;
        // SAFETY: Guaranteed by the caller.
        let exists = unsafe { get(tokenized_features, name.as_ptr(), name.len(), &mut value) };
        // SAFETY: The map keeps the value alive for the call, see above.
        exists.then(|| unsafe { BorrowedString::from_raw(value) })
    })
}
