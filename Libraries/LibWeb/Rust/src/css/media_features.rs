/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The values of the media features of a window.
//! https://www.w3.org/TR/mediaqueries-5/#media-descriptor-table

use crate::css::css_enums::keyword;
use crate::css::parser::query_parser::ResolvedFeatureValue;
use crate::css::parser::query_parser::media_feature_id;
use crate::dom::node_ref::NodeRef;
use crate::layout::paint_timing::viewport_size_of_document;
use crate::stage::MainThread;

/// The size of the viewport of a document, in CSS pixels, which is empty where it has no navigable.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct FfiViewportSize {
    pub width: f64,
    pub height: f64,
}

impl FfiViewportSize {
    /// The viewport of the navigable of `document`, or none where it has no navigable.
    pub(crate) fn of_document(main_thread: &mut MainThread<'_>, document: NodeRef) -> Option<Self> {
        let (width, height) = viewport_size_of_document(main_thread, document)?;
        Some(Self {
            width: width.to_double(),
            height: height.to_double(),
        })
    }
}

/// What the media features of a window read from it and from its page, which C++ gathers.
#[derive(Clone, Copy)]
#[cfg_attr(test, derive(Default))]
#[repr(C)]
pub struct MediaFeatureEnvironment {
    /// The window's innerWidth and innerHeight.
    pub inner_width: i32,
    pub inner_height: i32,
    /// The viewport that the lengths of a media query resolve against.
    pub viewport: FfiViewportSize,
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

/// A length of `pixels` CSS pixels, as C++'s CSSPixels holds an integer, which saturates.
fn length_from_integer(pixels: i32) -> ResolvedFeatureValue {
    const FRACTIONAL_BITS: i32 = 6;
    let length = if pixels > i32::MAX >> FRACTIONAL_BITS {
        f64::from(i32::MAX) / f64::from(1 << FRACTIONAL_BITS)
    } else if pixels < i32::MIN >> FRACTIONAL_BITS {
        f64::from(i32::MIN) / f64::from(1 << FRACTIONAL_BITS)
    } else {
        f64::from(pixels)
    };
    ResolvedFeatureValue::Length(length)
}

/// The value of the media feature whose ID is `id` in `environment`.
pub(super) fn query_media_feature(environment: &MediaFeatureEnvironment, id: usize) -> Option<ResolvedFeatureValue> {
    let high_or_standard = if environment.screen_shows_high_dynamic_range {
        keyword::HIGH
    } else {
        keyword::STANDARD
    };

    // FIXME: Many of these should be dependent on the hardware

    // https://www.w3.org/TR/mediaqueries-5/#media-descriptor-table
    Some(match id {
        media_feature_id::ANY_HOVER => ResolvedFeatureValue::Ident(keyword::HOVER),
        media_feature_id::ANY_POINTER => ResolvedFeatureValue::Ident(keyword::FINE),
        media_feature_id::ASPECT_RATIO => ResolvedFeatureValue::Ratio {
            numerator: f64::from(environment.inner_width),
            denominator: f64::from(environment.inner_height),
        },
        media_feature_id::COLOR => ResolvedFeatureValue::Integer(8),
        media_feature_id::COLOR_GAMUT => ResolvedFeatureValue::Ident(keyword::SRGB),
        media_feature_id::COLOR_INDEX => ResolvedFeatureValue::Integer(0),
        media_feature_id::DEVICE_ASPECT_RATIO => ResolvedFeatureValue::Ratio {
            numerator: f64::from(environment.screen_width),
            denominator: f64::from(environment.screen_height),
        },
        media_feature_id::DEVICE_HEIGHT => ResolvedFeatureValue::Length(environment.web_exposed_screen_height),
        media_feature_id::DEVICE_WIDTH => ResolvedFeatureValue::Length(environment.web_exposed_screen_width),
        // FIXME: Detect if window is fullscreen
        media_feature_id::DISPLAY_MODE => ResolvedFeatureValue::Ident(keyword::BROWSER),
        media_feature_id::DYNAMIC_RANGE => ResolvedFeatureValue::Ident(high_or_standard),
        media_feature_id::ENVIRONMENT_BLENDING => ResolvedFeatureValue::Ident(keyword::OPAQUE),
        media_feature_id::FORCED_COLORS => ResolvedFeatureValue::Ident(keyword::NONE),
        media_feature_id::GRID => ResolvedFeatureValue::Integer(0),
        media_feature_id::HEIGHT => length_from_integer(environment.inner_height),
        media_feature_id::HORIZONTAL_VIEWPORT_SEGMENTS => ResolvedFeatureValue::Integer(1),
        media_feature_id::HOVER => ResolvedFeatureValue::Ident(keyword::HOVER),
        media_feature_id::INVERTED_COLORS => ResolvedFeatureValue::Ident(keyword::NONE),
        media_feature_id::MONOCHROME => ResolvedFeatureValue::Integer(0),
        media_feature_id::NAV_CONTROLS => ResolvedFeatureValue::Ident(keyword::BACK),
        media_feature_id::ORIENTATION => {
            ResolvedFeatureValue::Ident(if environment.inner_height >= environment.inner_width {
                keyword::PORTRAIT
            } else {
                keyword::LANDSCAPE
            })
        }
        media_feature_id::OVERFLOW_BLOCK => ResolvedFeatureValue::Ident(keyword::SCROLL),
        media_feature_id::OVERFLOW_INLINE => ResolvedFeatureValue::Ident(keyword::SCROLL),
        media_feature_id::POINTER => ResolvedFeatureValue::Ident(keyword::FINE),
        // https://github.com/w3c/csswg-drafts/issues/7213
        // An SVG used as an image answers with the used `color-scheme` of the element referencing
        // it rather than with the page's preference, and the same image can be referenced twice on
        // one page with different answers.
        // NB: C++ answers which scheme that is.
        media_feature_id::PREFERS_COLOR_SCHEME => {
            ResolvedFeatureValue::Ident(if environment.prefers_dark_color_scheme {
                keyword::DARK
            } else {
                keyword::LIGHT
            })
        }
        media_feature_id::PREFERS_CONTRAST => ResolvedFeatureValue::Ident(match environment.preferred_contrast {
            PREFERRED_CONTRAST_LESS => keyword::LESS,
            PREFERRED_CONTRAST_MORE => keyword::MORE,
            _ => keyword::NO_PREFERENCE,
        }),
        // FIXME: Make this a preference
        media_feature_id::PREFERS_REDUCED_DATA => ResolvedFeatureValue::Ident(keyword::NO_PREFERENCE),
        // NB: As for prefers-contrast, C++ answers no preference for Auto.
        media_feature_id::PREFERS_REDUCED_MOTION => {
            ResolvedFeatureValue::Ident(if environment.prefers_reduced_motion {
                keyword::REDUCE
            } else {
                keyword::NO_PREFERENCE
            })
        }
        // FIXME: Make this a preference
        media_feature_id::PREFERS_REDUCED_TRANSPARENCY => ResolvedFeatureValue::Ident(keyword::NO_PREFERENCE),
        media_feature_id::RESOLUTION => ResolvedFeatureValue::Resolution(environment.device_pixel_ratio),
        // FIXME: Detect this from the display, if we can. Most displays aren't scanning and should return None.
        media_feature_id::SCAN => ResolvedFeatureValue::Ident(keyword::NONE),
        media_feature_id::SCRIPTING => ResolvedFeatureValue::Ident(if environment.scripting_is_enabled {
            keyword::ENABLED
        } else {
            keyword::NONE
        }),
        media_feature_id::UPDATE => ResolvedFeatureValue::Ident(keyword::FAST),
        media_feature_id::VERTICAL_VIEWPORT_SEGMENTS => ResolvedFeatureValue::Integer(1),
        media_feature_id::VIDEO_COLOR_GAMUT => ResolvedFeatureValue::Ident(keyword::SRGB),
        media_feature_id::VIDEO_DYNAMIC_RANGE => ResolvedFeatureValue::Ident(high_or_standard),
        media_feature_id::WEBKIT_DEVICE_PIXEL_RATIO => ResolvedFeatureValue::Number(environment.device_pixel_ratio),
        // https://compat.spec.whatwg.org/#css-media-queries-webkit-transform-3d
        // If the user agent supports 3D transforms, the value will be 1. Otherwise the value is 0.
        media_feature_id::WEBKIT_TRANSFORM_3D => ResolvedFeatureValue::Integer(1),
        media_feature_id::WIDTH => length_from_integer(environment.inner_width),
        _ => return None,
    })
}
