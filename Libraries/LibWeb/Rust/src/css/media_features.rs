/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The values of the media features of a window.
//! https://www.w3.org/TR/mediaqueries-5/#media-descriptor-table

use crate::css::css_enums::keyword;
use crate::css::parser::query_parser::FfiMediaFeatureValue;
use crate::css::parser::query_parser::FfiMediaFeatureValueKind;
use crate::css::parser::query_parser::media_feature_id;

/// What the media features of a window read from it and from its page, which C++ gathers.
#[repr(C)]
pub struct MediaFeatureEnvironment {
    /// The window's innerWidth and innerHeight.
    pub inner_width: i32,
    pub inner_height: i32,
    /// The width and height of the screen, in device pixels.
    pub screen_width: i32,
    pub screen_height: i32,
    /// The width and height of the web-exposed screen area, in CSS pixels.
    pub web_exposed_screen_width: f64,
    pub web_exposed_screen_height: f64,
    /// Whether the screen shows high dynamic range.
    pub screen_shows_high_dynamic_range: bool,
    /// Whether the preferred color scheme is dark rather than light.
    pub prefers_dark_color_scheme: bool,
    /// The preferred contrast, a PREFERRED_CONTRAST_*.
    pub preferred_contrast: u8,
    /// Whether the preferred motion is reduced.
    pub prefers_reduced_motion: bool,
    /// The window's devicePixelRatio.
    pub device_pixel_ratio: f64,
    /// Whether scripting is enabled for the window's associated document.
    pub scripting_is_enabled: bool,
}

#[allow(dead_code, reason = "C++ passes it")]
pub const PREFERRED_CONTRAST_NO_PREFERENCE: u8 = 0;
pub const PREFERRED_CONTRAST_LESS: u8 = 1;
pub const PREFERRED_CONTRAST_MORE: u8 = 2;

fn value(kind: FfiMediaFeatureValueKind, value: f64, second_value: f64) -> FfiMediaFeatureValue {
    FfiMediaFeatureValue {
        kind,
        keyword: 0,
        value,
        second_value,
    }
}

fn ident(keyword: u16) -> FfiMediaFeatureValue {
    FfiMediaFeatureValue {
        kind: FfiMediaFeatureValueKind::Ident,
        keyword,
        value: 0.0,
        second_value: 0.0,
    }
}

fn integer(integer: f64) -> FfiMediaFeatureValue {
    value(FfiMediaFeatureValueKind::Integer, integer, 0.0)
}

/// A length of `pixels` CSS pixels, as C++'s CSSPixels holds an integer, which saturates.
fn length_from_integer(pixels: i32) -> FfiMediaFeatureValue {
    const FRACTIONAL_BITS: i32 = 6;
    let length = if pixels > i32::MAX >> FRACTIONAL_BITS {
        f64::from(i32::MAX) / f64::from(1 << FRACTIONAL_BITS)
    } else if pixels < i32::MIN >> FRACTIONAL_BITS {
        f64::from(i32::MIN) / f64::from(1 << FRACTIONAL_BITS)
    } else {
        f64::from(pixels)
    };
    value(FfiMediaFeatureValueKind::Length, length, 0.0)
}

fn ratio(numerator: f64, denominator: f64) -> FfiMediaFeatureValue {
    value(FfiMediaFeatureValueKind::Ratio, numerator, denominator)
}

/// The value of the media feature whose ID is `id` in `environment`.
fn query_media_feature(environment: &MediaFeatureEnvironment, id: usize) -> FfiMediaFeatureValue {
    let high_or_standard = if environment.screen_shows_high_dynamic_range {
        keyword::HIGH
    } else {
        keyword::STANDARD
    };

    // FIXME: Many of these should be dependent on the hardware

    // https://www.w3.org/TR/mediaqueries-5/#media-descriptor-table
    match id {
        media_feature_id::ANY_HOVER => ident(keyword::HOVER),
        media_feature_id::ANY_POINTER => ident(keyword::FINE),
        media_feature_id::ASPECT_RATIO => {
            ratio(f64::from(environment.inner_width), f64::from(environment.inner_height))
        }
        media_feature_id::COLOR => integer(8.0),
        media_feature_id::COLOR_GAMUT => ident(keyword::SRGB),
        media_feature_id::COLOR_INDEX => integer(0.0),
        media_feature_id::DEVICE_ASPECT_RATIO => ratio(
            f64::from(environment.screen_width),
            f64::from(environment.screen_height),
        ),
        media_feature_id::DEVICE_HEIGHT => value(
            FfiMediaFeatureValueKind::Length,
            environment.web_exposed_screen_height,
            0.0,
        ),
        media_feature_id::DEVICE_WIDTH => value(
            FfiMediaFeatureValueKind::Length,
            environment.web_exposed_screen_width,
            0.0,
        ),
        // FIXME: Detect if window is fullscreen
        media_feature_id::DISPLAY_MODE => ident(keyword::BROWSER),
        media_feature_id::DYNAMIC_RANGE => ident(high_or_standard),
        media_feature_id::ENVIRONMENT_BLENDING => ident(keyword::OPAQUE),
        media_feature_id::FORCED_COLORS => ident(keyword::NONE),
        media_feature_id::GRID => integer(0.0),
        media_feature_id::HEIGHT => length_from_integer(environment.inner_height),
        media_feature_id::HORIZONTAL_VIEWPORT_SEGMENTS => integer(1.0),
        media_feature_id::HOVER => ident(keyword::HOVER),
        media_feature_id::INVERTED_COLORS => ident(keyword::NONE),
        media_feature_id::MONOCHROME => integer(0.0),
        media_feature_id::NAV_CONTROLS => ident(keyword::BACK),
        media_feature_id::ORIENTATION => ident(if environment.inner_height >= environment.inner_width {
            keyword::PORTRAIT
        } else {
            keyword::LANDSCAPE
        }),
        media_feature_id::OVERFLOW_BLOCK => ident(keyword::SCROLL),
        media_feature_id::OVERFLOW_INLINE => ident(keyword::SCROLL),
        media_feature_id::POINTER => ident(keyword::FINE),
        // https://github.com/w3c/csswg-drafts/issues/7213
        // An SVG used as an image answers with the used `color-scheme` of the element referencing
        // it rather than with the page's preference, and the same image can be referenced twice on
        // one page with different answers.
        // NB: C++ answers which scheme that is.
        media_feature_id::PREFERS_COLOR_SCHEME => ident(if environment.prefers_dark_color_scheme {
            keyword::DARK
        } else {
            keyword::LIGHT
        }),
        media_feature_id::PREFERS_CONTRAST => ident(match environment.preferred_contrast {
            PREFERRED_CONTRAST_LESS => keyword::LESS,
            PREFERRED_CONTRAST_MORE => keyword::MORE,
            _ => keyword::NO_PREFERENCE,
        }),
        // FIXME: Make this a preference
        media_feature_id::PREFERS_REDUCED_DATA => ident(keyword::NO_PREFERENCE),
        // NB: As for prefers-contrast, C++ answers no preference for Auto.
        media_feature_id::PREFERS_REDUCED_MOTION => ident(if environment.prefers_reduced_motion {
            keyword::REDUCE
        } else {
            keyword::NO_PREFERENCE
        }),
        // FIXME: Make this a preference
        media_feature_id::PREFERS_REDUCED_TRANSPARENCY => ident(keyword::NO_PREFERENCE),
        media_feature_id::RESOLUTION => value(
            FfiMediaFeatureValueKind::Resolution,
            environment.device_pixel_ratio,
            0.0,
        ),
        // FIXME: Detect this from the display, if we can. Most displays aren't scanning and should return None.
        media_feature_id::SCAN => ident(keyword::NONE),
        media_feature_id::SCRIPTING => ident(if environment.scripting_is_enabled {
            keyword::ENABLED
        } else {
            keyword::NONE
        }),
        media_feature_id::UPDATE => ident(keyword::FAST),
        media_feature_id::VERTICAL_VIEWPORT_SEGMENTS => integer(1.0),
        media_feature_id::VIDEO_COLOR_GAMUT => ident(keyword::SRGB),
        media_feature_id::VIDEO_DYNAMIC_RANGE => ident(high_or_standard),
        media_feature_id::WEBKIT_DEVICE_PIXEL_RATIO => {
            value(FfiMediaFeatureValueKind::Number, environment.device_pixel_ratio, 0.0)
        }
        // https://compat.spec.whatwg.org/#css-media-queries-webkit-transform-3d
        // If the user agent supports 3D transforms, the value will be 1. Otherwise the value is 0.
        media_feature_id::WEBKIT_TRANSFORM_3D => integer(1.0),
        media_feature_id::WIDTH => length_from_integer(environment.inner_width),
        _ => value(FfiMediaFeatureValueKind::Absent, 0.0, 0.0),
    }
}

/// Writes the value of each media feature in `environment` to `values`, by the media feature's ID.
///
/// # Safety
///
/// `values` must point to `count` values, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_css_query_media_features(
    environment: &MediaFeatureEnvironment,
    values: *mut FfiMediaFeatureValue,
    count: usize,
) {
    // SAFETY: Guaranteed by the caller.
    let values = unsafe { ak::slice_from_raw_parts_mut(values, count) };
    for (id, value) in values.iter_mut().enumerate() {
        *value = query_media_feature(environment, id);
    }
}
