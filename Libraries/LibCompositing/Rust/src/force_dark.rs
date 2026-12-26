/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Force-dark: a paint-time color filter for pages that offer no dark theme of their own. A classifier decides
//! whether a color inverts; a filter decides how. Chrome's decision logic, except that a background inverts whenever
//! that darkens it, with the inversion in Oklab, not CIE-Lab.

use ak::math;
use libgfx_rust::Color;
use libgfx_rust::image_frame::ImageFrameHandle;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ForceDarkSettings {
    /// Foreground colors dimmer than this invert. 255 inverts every foreground, 0 inverts none.
    pub foreground_brightness_threshold: i32,
    /// An explicit brightness threshold overrides the Oklab midpoint. 0 inverts every background, 255 inverts none.
    pub background_brightness_threshold: Option<i32>,
}

impl Default for ForceDarkSettings {
    // Chrome's shipped foreground threshold (dark_mode_settings_builder.cc).
    fn default() -> Self {
        Self {
            foreground_brightness_threshold: 150,
            background_brightness_threshold: None,
        }
    }
}

/// What a color is being used for; None marks a draw force-dark must leave alone. The roles map onto the two
/// classifiers the way Chrome's DarkModeFilter::ShouldApplyToColor maps them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum ForceDarkRole {
    #[default]
    None,
    Foreground,
    ListSymbol,
    Background,
    Svg,
    Border,
    Selection,
    /// A background image drawn as a fill: a narrow strip stretched or repeated past icon size, which force-dark
    /// darkens only when it's light, as it does a background color.
    BackgroundFill,
}

impl ForceDarkRole {
    fn classifies_as_background(self) -> bool {
        matches!(
            self,
            ForceDarkRole::Background | ForceDarkRole::Selection | ForceDarkRole::BackgroundFill
        )
    }
}

/// Perceived brightness, ITU-R BT.601 luma over the 0..=255 channels.
pub fn brightness(color: Color) -> i32 {
    let weighted = color.red() as i32 * 299 + color.green() as i32 * 587 + color.blue() as i32 * 114;
    weighted / 1000
}

/// Classify one background color sampled across the canvas. The cutoff stays at mid-gray regardless of the
/// brightness thresholds that decide which colors the filter inverts.
pub fn canvas_is_already_dark(canvas: Color) -> bool {
    brightness(canvas) < 128
}

/// The two thresholds read in opposite directions, and so do their degenerate ends: a foreground threshold of 255
/// inverts everything, while a background threshold of 255 inverts nothing.
pub fn should_invert(color: Color, role: ForceDarkRole, settings: &ForceDarkSettings) -> bool {
    if role == ForceDarkRole::None {
        return false;
    }
    if role.classifies_as_background() {
        let Some(threshold) = settings.background_brightness_threshold else {
            return oklab(color).0 > LIGHTNESS_LIFT / 2.0;
        };
        if threshold >= 255 {
            return false;
        }
        if threshold <= 0 {
            return true;
        }
        return brightness(color) > threshold;
    }

    let threshold = settings.foreground_brightness_threshold;
    if threshold >= 255 {
        return true;
    }
    if threshold <= 0 {
        return false;
    }
    brightness(color) < threshold
}

// Grays landing between these two snap to the dark surface color, so the near-blacks an inverted page produces come
// out as one surface instead of a spread of almost-identical values.
const GRAY_BRIGHTNESS_THRESHOLD: f32 = 32.0 / 255.0;
const GRAY_BAND_FLOOR: f32 = 18.0 / 255.0;

// Lightness inversion is L -> LIGHTNESS_LIFT - L, clamped to 1.0. The value is one plus the Oklab lightness of the dark
// surface gray, so white inverts onto the dark surface by itself and the grays above it keep their spacing. Snapping
// white up to the surface instead would crush it against the light grays that land just above the gray band.
const LIGHTNESS_LIFT: f32 = 1.2264;

// The contrast floor selection colors are raised to, against the dark surface color; Chrome's
// color_utils::kMinimumVisibleContrastRatio.
const MINIMUM_VISIBLE_CONTRAST_RATIO: f64 = 3.0;
const MINIMUM_READABLE_CONTRAST_RATIO: f64 = 4.5;
// NB: This is the dark Canvas system color, so that a page darkened here lands on the same surface as a page that is
//     dark on its own.
const DARK_SURFACE: Color = Color::from_rgb(28, 28, 30);

fn srgb_channel_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        math::pow((c + 0.055) / 1.055, 2.4)
    }
}

fn linear_channel_to_srgb(c: f32) -> f32 {
    if c <= 0.0031308 {
        c * 12.92
    } else {
        1.055 * math::pow(c, 1.0 / 2.4) - 0.055
    }
}

pub fn srgb_to_oklab(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let r = srgb_channel_to_linear(r);
    let g = srgb_channel_to_linear(g);
    let b = srgb_channel_to_linear(b);

    let l = math::cbrt(0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b);
    let m = math::cbrt(0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b);
    let s = math::cbrt(0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b);

    (
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    )
}

pub fn oklab_to_srgb(l: f32, a: f32, b: f32) -> (f32, f32, f32) {
    let l_ = l + 0.396_337_78 * a + 0.215_803_76 * b;
    let m_ = l - 0.105_561_346 * a - 0.063_854_17 * b;
    let s_ = l - 0.089_484_18 * a - 1.291_485_5 * b;

    let l_cubed = l_ * l_ * l_;
    let m_cubed = m_ * m_ * m_;
    let s_cubed = s_ * s_ * s_;

    let r = 4.076_741_7 * l_cubed - 3.307_711_6 * m_cubed + 0.230_969_94 * s_cubed;
    let g = -1.268_438 * l_cubed + 2.609_757_4 * m_cubed - 0.341_319_38 * s_cubed;
    let b = -0.0041960863 * l_cubed - 0.703_418_6 * m_cubed + 1.707_614_7 * s_cubed;

    (
        linear_channel_to_srgb(r).clamp(0.0, 1.0),
        linear_channel_to_srgb(g).clamp(0.0, 1.0),
        linear_channel_to_srgb(b).clamp(0.0, 1.0),
    )
}

/// Snap near-black grays to the dark surface color. Operates in sRGB channel space, not Oklab.
pub fn adjust_gray(color: Color) -> Color {
    let r = color.red() as f32 / 255.0;
    let g = color.green() as f32 / 255.0;
    let b = color.blue() as f32 / 255.0;

    const EPSILON: f32 = 1.0 / 255.0;
    let is_gray = (r - g).abs() <= EPSILON && (r - b).abs() <= EPSILON;
    if is_gray && r < GRAY_BRIGHTNESS_THRESHOLD && r > GRAY_BAND_FLOOR {
        return Color::from_rgba(
            DARK_SURFACE.red(),
            DARK_SURFACE.green(),
            DARK_SURFACE.blue(),
            color.alpha(),
        );
    }
    color
}

fn oklab(color: Color) -> (f32, f32, f32) {
    srgb_to_oklab(
        color.red() as f32 / 255.0,
        color.green() as f32 / 255.0,
        color.blue() as f32 / 255.0,
    )
}

fn from_oklab(lightness: f32, a: f32, b: f32, alpha: u8) -> Color {
    let (r, g, bl) = oklab_to_srgb(lightness, a, b);
    Color::from_rgba(
        (r * 255.0).round() as u8,
        (g * 255.0).round() as u8,
        (bl * 255.0).round() as u8,
        alpha,
    )
}

fn with_lightness(color: Color, lightness: f32) -> Color {
    let (_, a, b) = oklab(color);
    from_oklab(lightness, a, b, color.alpha())
}

/// Invert a color's lightness in Oklab, preserving hue, chroma and alpha.
pub fn invert_lightness(color: Color) -> Color {
    let (l, a, b) = oklab(color);
    adjust_gray(from_oklab((LIGHTNESS_LIFT - l).min(1.0), a, b, color.alpha()))
}

/// Move lightness until what the color paints — its composite over the opaque backdrop — clears the target
/// contrast, keeping the candidate nearest the original that does. Chrome only lightens, and judges the raw color;
/// a backdrop left light needs the other direction, and a translucent color only ever shows as its composite.
pub fn adjust_for_contrast(color: Color, backdrop: Color, target_ratio: f64) -> Color {
    let clears = |candidate: Color| backdrop.blend(candidate).contrast_ratio(backdrop) >= target_ratio;
    if clears(color) {
        return color;
    }

    let start_lightness = oklab(color).0;

    // Lighter when white clears, darker when only black does; when the alpha lets neither reach the target,
    // the pole that paints more contrast is the best the authored alpha allows.
    let white = with_lightness(color, 1.0);
    let black = with_lightness(color, 0.0);
    let pole = if clears(white) {
        1.0f32
    } else if clears(black) {
        0.0f32
    } else if backdrop.blend(white).contrast_ratio(backdrop) >= backdrop.blend(black).contrast_ratio(backdrop) {
        1.0f32
    } else {
        0.0f32
    };
    let mut near = start_lightness;
    let mut far = pole;
    let mut best = with_lightness(color, pole);
    for _ in 0..16 {
        let mid = (near + far) / 2.0;
        let candidate = with_lightness(color, mid);
        if clears(candidate) {
            best = candidate;
            far = mid;
        } else {
            near = mid;
        }
    }
    best
}

/// Chrome's border half of AdjustDarkenColor (crbug.com/1263545): a border still clearing the readable mark against
/// the darkened page reads as glare, so it steps down until it doesn't. Black borders are exempt, matching Chrome.
pub fn adjust_border_against_backdrop(color: Color, backdrop: Color) -> Color {
    let mut current = color;
    loop {
        if current.red() == 0 && current.green() == 0 && current.blue() == 0 {
            return current;
        }
        if backdrop.blend(current).contrast_ratio(backdrop) < MINIMUM_READABLE_CONTRAST_RATIO {
            return current;
        }
        current = darken(current);
    }
}

/// One step of Blink's Color::Dark(): scale every channel so the brightest one drops by a third of full scale.
/// A step from a channel already at or below that third lands on black, which ends the border loop above.
fn darken(color: Color) -> Color {
    let brightest = color.red().max(color.green()).max(color.blue()) as f32 / 255.0;
    let multiplier = if brightest == 0.0 {
        0.0
    } else {
        ((brightest - 0.33) / brightest).max(0.0)
    };
    Color::from_rgba(
        (color.red() as f32 * multiplier).round() as u8,
        (color.green() as f32 * multiplier).round() as u8,
        (color.blue() as f32 * multiplier).round() as u8,
        color.alpha(),
    )
}

/// A resolver that memoizes the colors it has already worked out, the way Chrome's DarkModeInvertedColorCache does: a
/// page reuses few distinct colors, so recording stops paying the Oklab round trip per command.
pub struct ForceDarkResolver {
    settings: ForceDarkSettings,
    resolved: HashMap<(Color, bool), Color>,
}

const RESOLVED_COLOR_CACHE_CAPACITY: usize = 1024;

impl ForceDarkResolver {
    pub fn settings(&self) -> ForceDarkSettings {
        self.settings
    }

    pub fn new(settings: ForceDarkSettings) -> Self {
        Self {
            settings,
            resolved: HashMap::new(),
        }
    }

    pub fn resolve(&mut self, color: Color, role: ForceDarkRole) -> Color {
        self.resolve_against_backdrop(color, role, None)
    }

    pub fn resolve_against_backdrop(&mut self, color: Color, role: ForceDarkRole, backdrop: Option<Color>) -> Color {
        if role == ForceDarkRole::None || color.alpha() == 0 {
            return color;
        }
        let resolved = self.resolve_color(color, role);
        match role {
            ForceDarkRole::Border => adjust_border_against_backdrop(resolved, self.resolve_backdrop(backdrop)),
            ForceDarkRole::Selection => adjust_for_contrast(
                resolved,
                self.resolve_backdrop(backdrop),
                MINIMUM_VISIBLE_CONTRAST_RATIO,
            ),
            _ => resolved,
        }
    }

    fn resolve_backdrop(&mut self, backdrop: Option<Color>) -> Color {
        let Some(backdrop) = backdrop.filter(|color| color.alpha() == 255) else {
            return DARK_SURFACE;
        };
        self.resolve_color(backdrop, ForceDarkRole::Background)
    }

    /// Resolve every stop in a gradient. Each one goes through the filter on its own, so the gradient darkens while
    /// keeping its shape rather than flattening toward a single color.
    pub fn resolve_each(&mut self, colors: &[Color], role: ForceDarkRole) -> Vec<Color> {
        colors.iter().map(|color| self.resolve(*color, role)).collect()
    }

    fn resolve_color(&mut self, color: Color, role: ForceDarkRole) -> Color {
        let key = (color, role.classifies_as_background());
        if let Some(resolved) = self.resolved.get(&key) {
            return *resolved;
        }
        if self.resolved.len() >= RESOLVED_COLOR_CACHE_CAPACITY {
            self.resolved.clear();
        }
        let resolved = if should_invert(color, role, &self.settings) {
            invert_lightness(color)
        } else {
            color
        };
        self.resolved.insert(key, resolved);
        resolved
    }
}

// Images at most this large in CSS pixels count as icons; larger is a photo unless the source is narrow enough to
// be a separator. Chrome's values (paint_auto_dark_mode.cc).
const MAX_ICON_LENGTH_CSS: f32 = 64.0;
const MAX_SEPARATOR_SOURCE_LENGTH: i32 = 8;

/// Whether an image drawn at this size may be classified at all. Photo-sized images are left untouched without ever
/// being sampled.
pub fn image_size_allows_classification(dest_width_css: f32, dest_height_css: f32, source_size: (i32, i32)) -> bool {
    if dest_width_css <= MAX_ICON_LENGTH_CSS && dest_height_css <= MAX_ICON_LENGTH_CSS {
        return true;
    }
    source_size.0 <= MAX_SEPARATOR_SOURCE_LENGTH || source_size.1 <= MAX_SEPARATOR_SOURCE_LENGTH
}

/// The role of a background image repeated across an area this size: A narrow image repeated past icon size is a
/// fill, even when each of its tiles is small enough to be an icon.
pub fn role_for_repeated_background(
    tile_role: ForceDarkRole,
    painted_device_width: f32,
    painted_device_height: f32,
    device_pixels_per_css_pixel: f64,
    source_size: (i32, i32),
) -> ForceDarkRole {
    let scale = device_pixels_per_css_pixel as f32;
    let narrow = source_size.0 <= MAX_SEPARATOR_SOURCE_LENGTH || source_size.1 <= MAX_SEPARATOR_SOURCE_LENGTH;
    let icon_sized =
        painted_device_width / scale <= MAX_ICON_LENGTH_CSS && painted_device_height / scale <= MAX_ICON_LENGTH_CSS;
    if tile_role == ForceDarkRole::Background && scale > 0.0 && narrow && !icon_sized {
        ForceDarkRole::BackgroundFill
    } else {
        tile_role
    }
}

/// Whether the content of an SVG root with a border box this size may be darkened: Only an icon-sized one's is, as for
/// images. The size is in CSS pixels, so page zoom can't flip it.
pub fn svg_root_size_allows_darkening(width_css: f32, height_css: f32) -> bool {
    width_css <= MAX_ICON_LENGTH_CSS && height_css <= MAX_ICON_LENGTH_CSS
}

/// The role an image draw takes: the one the call site meant, or None for a photo-sized image. The gate is sized in
/// CSS pixels so page zoom can't flip an icon into a photo.
pub fn role_for_image(
    role: ForceDarkRole,
    dest_device_width: f32,
    dest_device_height: f32,
    device_pixels_per_css_pixel: f64,
    source_size: (i32, i32),
) -> ForceDarkRole {
    let scale = device_pixels_per_css_pixel as f32;
    if scale <= 0.0 {
        return ForceDarkRole::None;
    }
    let (width_css, height_css) = (dest_device_width / scale, dest_device_height / scale);
    if !image_size_allows_classification(width_css, height_css, source_size) {
        return ForceDarkRole::None;
    }
    let icon_sized = width_css <= MAX_ICON_LENGTH_CSS && height_css <= MAX_ICON_LENGTH_CSS;
    if role == ForceDarkRole::Background && !icon_sized {
        ForceDarkRole::BackgroundFill
    } else {
        role
    }
}

// Image classification: an icon or line art reads fine inverted; a photo inverted is grotesque. Features and
// thresholds are Chrome's (dark_mode_image_classifier.cc); the band Chrome hands to a neural network declines here.

/// A pixel reads as light at or above this BT.601 luma.
const HIGH_LIGHTNESS: i32 = 96;

/// Channel spread at or below which a pixel reads as gray rather than colored.
const GRAY_CHANNEL_SPREAD: i32 = 8;

/// Chroma at or above which a pixel reads as vividly saturated.
const HIGH_SATURATION: i32 = 80;

/// Chroma at or above which a pixel still carries hue, even muted. Set well below HIGH_SATURATION so that mid-tone
/// art counts, while grayscale text and JPEG chroma noise don't.
const CHROMATIC: i32 = 20;

/// Below this share of the available buckets an image has too few colors to be a photo. Indexed by is_colorful.
pub const LOW_COLOR_COUNT: [f32; 2] = [0.8125, 0.015137];

/// Above this share an image is photographic. Between the two marks is the band Chrome hands to its network.
pub const HIGH_COLOR_COUNT: [f32; 2] = [1.0, 0.025635];

const TRANSPARENCY_RATIO: f32 = 0.4;
const HIGH_LUMINANCE_RATIO: f32 = 0.5;
const HIGH_SATURATION_RATIO: f32 = 0.3;
const LOW_SATURATION_RATIO: f32 = 0.1;
const CHROMATIC_PIXEL_RATIO: f32 = 0.5;

/// Four bits of illumination for gray, four bits per channel for color.
const MAX_BUCKETS: [f32; 2] = [16.0, 4096.0];

/// What sampling an image tells us about it. Ratios are all shares of the samples taken.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImageFeatures {
    pub color_buckets_ratio: f32,
    pub transparency_ratio: f32,
    pub high_luminance_ratio: f32,
    pub saturated_pixel_ratio: f32,
    pub chromatic_pixel_ratio: f32,
    pub is_colorful: bool,
}

fn is_gray(color: Color) -> bool {
    let (r, g, b) = (color.red() as i32, color.green() as i32, color.blue() as i32);
    (r - g).abs() + (g - b).abs() <= GRAY_CHANNEL_SPREAD
}

fn chroma(color: Color) -> i32 {
    let (r, g, b) = (color.red() as i32, color.green() as i32, color.blue() as i32);
    r.max(g).max(b) - r.min(g).min(b)
}

/// How much of the available bucket space the samples occupy. A photo spreads across many buckets; a logo sits in a
/// handful.
fn color_buckets_ratio(samples: &[Color], is_colorful: bool) -> f32 {
    let mut seen = HashSet::new();
    for sample in samples {
        let bucket = if is_colorful {
            ((sample.red() as u16 >> 4) << 8) | ((sample.green() as u16 >> 4) << 4) | (sample.blue() as u16 >> 4)
        } else {
            let illumination = (sample.red() as u16 * 5 + sample.green() as u16 * 3 + sample.blue() as u16 * 2) / 10;
            illumination / 16
        };
        seen.insert(bucket);
    }
    seen.len() as f32 / MAX_BUCKETS[is_colorful as usize]
}

/// What force-dark does with an image, going by its pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageVerdict {
    /// Whether it inverts the lightness of the image, as it does that of an icon or line art.
    pub as_image: bool,
    /// Whether it does when the image is drawn as a background fill: Only a light one.
    pub as_fill: bool,
}

impl ImageVerdict {
    pub fn of(frame: &ImageFrameHandle) -> Self {
        // Coarse by design: the verdict only must tell line art from photos; a large image shouldn't pay per-pixel to
        // be asked.
        const MAX_SAMPLED_PIXELS: f64 = 1000.0;

        let (width, height) = (frame.width() as usize, frame.height() as usize);
        let step = ((width as f64 * height as f64 / MAX_SAMPLED_PIXELS).sqrt().ceil() as usize).max(1);
        let mut opaque_samples = Vec::new();
        let mut sampled_count = 0;
        for y in (0..height).step_by(step) {
            for x in (0..width).step_by(step) {
                let color = frame.pixel(x, y);
                sampled_count += 1;
                // A pixel this sheer says something about the image's shape rather than its palette — so it's counted
                // toward transparency, but kept out of the palette samples.
                if color.alpha() >= 128 {
                    opaque_samples.push(color);
                }
            }
        }
        if opaque_samples.is_empty() {
            return Self {
                as_image: false,
                as_fill: false,
            };
        }
        let transparency_ratio = (sampled_count - opaque_samples.len()) as f32 / sampled_count as f32;
        let features = features_from_samples(&opaque_samples, transparency_ratio);
        Self {
            as_image: should_filter(&features),
            as_fill: should_filter_fill(&opaque_samples, &features),
        }
    }
}

pub fn features_from_samples(samples: &[Color], transparency_ratio: f32) -> ImageFeatures {
    let count = samples.len();
    if count == 0 {
        // Nothing sampled is nothing to judge on; a ratio at the photographic end declines below.
        return ImageFeatures {
            color_buckets_ratio: 1.0,
            transparency_ratio,
            high_luminance_ratio: 0.0,
            saturated_pixel_ratio: 0.0,
            chromatic_pixel_ratio: 0.0,
            is_colorful: false,
        };
    }

    let mut color_pixels = 0usize;
    let mut light_pixels = 0usize;
    let mut saturated_pixels = 0usize;
    let mut chromatic_pixels = 0usize;
    for sample in samples {
        if !is_gray(*sample) {
            color_pixels += 1;
        }
        if brightness(*sample) >= HIGH_LIGHTNESS {
            light_pixels += 1;
        }
        let chroma = chroma(*sample);
        if chroma >= HIGH_SATURATION {
            saturated_pixels += 1;
        }
        if chroma >= CHROMATIC {
            chromatic_pixels += 1;
        }
    }

    // A hundredth of the samples carrying color is enough to treat the whole image as colored.
    let is_colorful = color_pixels > count / 100;
    ImageFeatures {
        color_buckets_ratio: color_buckets_ratio(samples, is_colorful),
        transparency_ratio,
        high_luminance_ratio: light_pixels as f32 / count as f32,
        saturated_pixel_ratio: saturated_pixels as f32 / count as f32,
        chromatic_pixel_ratio: chromatic_pixels as f32 / count as f32,
        is_colorful,
    }
}

pub fn should_filter_fill(samples: &[Color], features: &ImageFeatures) -> bool {
    let settings = ForceDarkSettings::default();
    let is_light = |color| should_invert(color, ForceDarkRole::BackgroundFill, &settings);
    if let Some((first, rest)) = samples.split_first()
        && features.transparency_ratio == 0.0
        && rest.iter().all(|sample| sample == first)
    {
        return is_light(*first);
    }
    if !should_filter(features) {
        return false;
    }
    let light_samples = samples.iter().filter(|sample| is_light(**sample)).count();
    light_samples as f32 > samples.len() as f32 * HIGH_LUMINANCE_RATIO
}

pub fn should_filter(features: &ImageFeatures) -> bool {
    // Light pixels floating on transparency would darken into whatever dark backdrop sits behind them, so the image
    // would sink out of view rather than adapt.
    if features.transparency_ratio > TRANSPARENCY_RATIO && features.high_luminance_ratio > HIGH_LUMINANCE_RATIO {
        return false;
    }

    // A colorful limited palette carries its colors as meaning: inverted, a saturated red comes back teal. Judged off
    // the upper bucket mark so compression artifacts inflating the count can't disqualify it.
    let limited_palette =
        features.is_colorful && features.color_buckets_ratio < HIGH_COLOR_COUNT[features.is_colorful as usize];
    if limited_palette {
        if features.saturated_pixel_ratio > HIGH_SATURATION_RATIO {
            return false;
        }
        // A mostly-light field with a smaller vivid region. The light pixels dilute the ratio, so this needs its own
        // lower mark rather than the one above.
        if features.high_luminance_ratio > HIGH_LUMINANCE_RATIO && features.saturated_pixel_ratio > LOW_SATURATION_RATIO
        {
            return false;
        }
        // Muted mid-tones still carry hue. Grayscale text and JPEG chroma noise stay under this.
        if features.chromatic_pixel_ratio > CHROMATIC_PIXEL_RATIO {
            return false;
        }
    }

    // Too few colors to be a photo: an icon, a logo, line art, text rendered to an image.
    if features.color_buckets_ratio < LOW_COLOR_COUNT[features.is_colorful as usize] {
        return true;
    }

    false
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHITE: Color = Color::from_rgb(255, 255, 255);
    const BLACK: Color = Color::from_rgb(0, 0, 0);

    fn resolve(color: Color, role: ForceDarkRole, settings: &ForceDarkSettings) -> Color {
        ForceDarkResolver::new(*settings).resolve(color, role)
    }

    fn resolve_against_backdrop(
        color: Color,
        role: ForceDarkRole,
        backdrop: Option<Color>,
        settings: &ForceDarkSettings,
    ) -> Color {
        ForceDarkResolver::new(*settings).resolve_against_backdrop(color, role, backdrop)
    }

    fn thresholds(foreground: i32, background: i32) -> ForceDarkSettings {
        ForceDarkSettings {
            foreground_brightness_threshold: foreground,
            background_brightness_threshold: Some(background),
        }
    }

    #[test]
    fn brightness_uses_bt601_weights() {
        assert_eq!(brightness(WHITE), 255);
        assert_eq!(brightness(BLACK), 0);
        assert!(brightness(Color::from_rgb(0, 255, 0)) > brightness(Color::from_rgb(255, 0, 0)));
        assert!(brightness(Color::from_rgb(255, 0, 0)) > brightness(Color::from_rgb(0, 0, 255)));
    }

    #[test]
    fn foreground_inverts_below_its_threshold() {
        let settings = thresholds(128, 128);
        assert!(should_invert(BLACK, ForceDarkRole::Foreground, &settings));
        assert!(!should_invert(WHITE, ForceDarkRole::Foreground, &settings));
        assert!(!should_invert(
            Color::from_rgb(128, 128, 128),
            ForceDarkRole::Foreground,
            &settings
        ));
    }

    #[test]
    fn a_fill_is_inverted_only_when_it_is_light() {
        let dark_strip: Vec<Color> = (0..60).map(|value| Color::from_rgb(value, value, value)).collect();
        let light_strip: Vec<Color> = (0..60)
            .map(|value| Color::from_rgb(255 - value, 255 - value, 255 - value))
            .collect();
        let gray_strip: Vec<Color> = (0..60).map(|_| Color::from_rgb(100, 100, 100)).collect();
        let dark = features_from_samples(&dark_strip, 0.0);
        let light = features_from_samples(&light_strip, 0.0);
        let gray = features_from_samples(&gray_strip, 0.0);
        assert!(should_filter(&dark));
        assert!(!should_filter_fill(&dark_strip, &dark));
        assert!(should_filter(&gray));
        assert!(!should_filter_fill(&gray_strip, &gray));
        assert!(should_filter_fill(&light_strip, &light));
    }

    #[test]
    fn only_a_background_image_past_icon_size_is_a_fill() {
        assert_eq!(
            role_for_image(ForceDarkRole::Background, 300.0, 200.0, 1.0, (1, 60)),
            ForceDarkRole::BackgroundFill
        );
        assert_eq!(
            role_for_image(ForceDarkRole::Background, 300.0, 200.0, 2.0, (1, 60)),
            ForceDarkRole::BackgroundFill
        );
        assert_eq!(
            role_for_image(ForceDarkRole::Background, 32.0, 32.0, 1.0, (16, 16)),
            ForceDarkRole::Background
        );
        assert_eq!(
            role_for_image(ForceDarkRole::Background, 300.0, 200.0, 1.0, (300, 200)),
            ForceDarkRole::None
        );
        assert_eq!(
            role_for_image(ForceDarkRole::Foreground, 300.0, 2.0, 1.0, (300, 2)),
            ForceDarkRole::Foreground
        );
        assert_eq!(
            role_for_repeated_background(ForceDarkRole::Background, 300.0, 200.0, 1.0, (1, 60)),
            ForceDarkRole::BackgroundFill
        );
        assert_eq!(
            role_for_repeated_background(ForceDarkRole::Background, 300.0, 200.0, 1.0, (16, 16)),
            ForceDarkRole::Background
        );
        assert_eq!(
            role_for_repeated_background(ForceDarkRole::Background, 48.0, 48.0, 1.0, (1, 16)),
            ForceDarkRole::Background
        );
    }

    #[test]
    fn only_background_samples_darker_than_mid_gray_count_as_dark() {
        assert!(canvas_is_already_dark(Color::from_rgb(0x41, 0x53, 0x64)));
        assert!(canvas_is_already_dark(Color::from_rgb(0x0f, 0x0f, 0x0f)));
        assert!(canvas_is_already_dark(Color::from_rgb(127, 127, 127)));
        assert!(!canvas_is_already_dark(Color::from_rgb(128, 128, 128)));
        assert!(!canvas_is_already_dark(Color::from_rgb(255, 255, 255)));
    }

    #[test]
    fn black_text_contrasts_with_light_backgrounds() {
        let mut resolver = ForceDarkResolver::new(ForceDarkSettings::default());
        let text = resolver.resolve(BLACK, ForceDarkRole::Foreground);
        assert_eq!(text, WHITE);
        for (background, expected) in [
            (0xff999999, 0xff707070),
            (0xffcccccc, 0xff434343),
            (0xffffc107, 0xff6b3300),
            (0xffffd814, 0xff542e00),
            (0xffff9800, 0xff953500),
            (0xffb5e941, 0xff244900),
            (0xff0dcaf0, 0xff006588),
        ] {
            let resolved = resolver.resolve(Color(background), ForceDarkRole::Background);
            assert_eq!(resolved, Color(expected));
            assert!(text.contrast_ratio(resolved) >= MINIMUM_READABLE_CONTRAST_RATIO);
        }
    }

    #[test]
    fn backgrounds_never_get_lighter() {
        let mut resolver = ForceDarkResolver::new(ForceDarkSettings::default());
        for r in (0..=255).step_by(15) {
            for g in (0..=255).step_by(15) {
                for b in (0..=255).step_by(15) {
                    let color = Color::from_rgb(r, g, b);
                    let resolved = resolver.resolve(color, ForceDarkRole::Background);
                    assert!(resolved.relative_luminance() <= color.relative_luminance(), "{color:?}");
                    assert!(
                        WHITE.contrast_ratio(resolved) >= MINIMUM_VISIBLE_CONTRAST_RATIO,
                        "{color:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn background_grays_meet_at_the_inversion_midpoint() {
        let mut resolver = ForceDarkResolver::new(ForceDarkSettings::default());
        let gray = |v| Color::from_rgb(v, v, v);
        for (input, expected) in [(131, 131), (132, 132), (133, 131), (204, 67), (205, 66), (206, 65)] {
            assert_eq!(resolver.resolve(gray(input), ForceDarkRole::Background), gray(expected));
        }
    }

    #[test]
    fn solid_strips_match_background_colors() {
        for color in [
            Color(0xff808080),
            Color(0xffcccccc),
            Color(0xffffd814),
            Color(0xff0dcaf0),
        ] {
            let samples = [color; 64];
            let filtered = should_filter_fill(&samples, &features_from_samples(&samples, 0.0));
            let painted = if filtered { invert_lightness(color) } else { color };
            assert_eq!(
                painted,
                resolve(color, ForceDarkRole::Background, &ForceDarkSettings::default())
            );
        }
    }

    #[test]
    fn translucent_backgrounds_keep_their_alpha() {
        let mut resolver = ForceDarkResolver::new(ForceDarkSettings::default());
        for (color, expected) in [(WHITE, DARK_SURFACE), (Color(0xffffc107), Color(0xff6b3300))] {
            let resolved = resolver.resolve(color.with_alpha(128), ForceDarkRole::Background);
            assert_eq!(resolved, expected.with_alpha(128));
            assert!(WHITE.contrast_ratio(DARK_SURFACE.blend(resolved)) >= MINIMUM_READABLE_CONTRAST_RATIO);
        }
    }

    #[test]
    fn selections_and_borders_use_the_darkened_backdrop() {
        let mut resolver = ForceDarkResolver::new(ForceDarkSettings::default());
        let backdrop = Color(0xffcccccc);
        let painted = resolver.resolve(backdrop, ForceDarkRole::Background);
        let selection = resolver.resolve_against_backdrop(backdrop, ForceDarkRole::Selection, Some(backdrop));
        assert!(selection.contrast_ratio(painted) >= MINIMUM_VISIBLE_CONTRAST_RATIO);
        let border = resolver.resolve_against_backdrop(WHITE, ForceDarkRole::Border, Some(backdrop));
        assert_eq!(border, Color(0xffababab));
    }

    #[test]
    fn background_inverts_above_its_threshold() {
        let settings = thresholds(150, 128);
        assert!(should_invert(WHITE, ForceDarkRole::Background, &settings));
        assert!(!should_invert(BLACK, ForceDarkRole::Background, &settings));
        assert!(!should_invert(
            Color::from_rgb(128, 128, 128),
            ForceDarkRole::Background,
            &settings
        ));
    }

    #[test]
    fn degenerate_foreground_thresholds_short_circuit() {
        assert!(should_invert(WHITE, ForceDarkRole::Foreground, &thresholds(255, 255)));
        assert!(!should_invert(BLACK, ForceDarkRole::Foreground, &thresholds(0, 0)));
    }

    #[test]
    fn degenerate_background_thresholds_are_reversed() {
        assert!(!should_invert(WHITE, ForceDarkRole::Background, &thresholds(150, 255)));
        assert!(should_invert(BLACK, ForceDarkRole::Background, &thresholds(150, 0)));
    }

    #[test]
    fn selection_classifies_with_the_background_rule() {
        // Chrome sends kSelection through the background classifier (DarkModeFilter::ShouldApplyToColor); a light
        // selection color inverts, a dark one is left alone.
        let settings = ForceDarkSettings::default();
        assert!(should_invert(
            Color::from_rgb(224, 224, 224),
            ForceDarkRole::Selection,
            &settings
        ));
        assert!(!should_invert(
            Color::from_rgb(40, 40, 60),
            ForceDarkRole::Selection,
            &settings
        ));
    }

    #[test]
    fn borders_svg_and_list_symbols_classify_with_the_foreground_rule() {
        let settings = thresholds(128, 128);
        for role in [ForceDarkRole::Border, ForceDarkRole::Svg, ForceDarkRole::ListSymbol] {
            assert!(should_invert(BLACK, role, &settings));
            assert!(!should_invert(WHITE, role, &settings));
        }
    }

    #[test]
    fn defaults_preserve_already_dark_pages() {
        let settings = ForceDarkSettings::default();
        let dark_background = Color::from_rgb(0x20, 0x20, 0x20);
        let light_text = Color::from_rgb(0xee, 0xee, 0xee);
        assert_eq!(
            resolve(dark_background, ForceDarkRole::Background, &settings),
            dark_background
        );
        assert_eq!(resolve(light_text, ForceDarkRole::Foreground, &settings), light_text);
        // While the light background and dark text of a light page invert.
        assert_ne!(resolve(WHITE, ForceDarkRole::Background, &settings), WHITE);
        assert_ne!(resolve(BLACK, ForceDarkRole::Foreground, &settings), BLACK);
    }

    #[test]
    fn oklab_round_trips() {
        for color in [WHITE, BLACK, Color::from_rgb(200, 30, 90), Color::from_rgb(18, 52, 86)] {
            let (r, g, b) = (
                color.red() as f32 / 255.0,
                color.green() as f32 / 255.0,
                color.blue() as f32 / 255.0,
            );
            let (l, a, bb) = srgb_to_oklab(r, g, b);
            let (r2, g2, b2) = oklab_to_srgb(l, a, bb);
            assert!((r - r2).abs() < 0.01, "r {r} -> {r2}");
            assert!((g - g2).abs() < 0.01, "g {g} -> {g2}");
            assert!((b - b2).abs() < 0.01, "b {b} -> {b2}");
        }
    }

    #[test]
    fn white_lands_on_the_dark_surface_value() {
        // White inverts to the surface gray, inside adjust_gray's band, and snaps to the surface value. Pinning the exact result
        // matters: a lift landing white below the band crushes it toward black, and brightness > 0 wouldn't notice.
        assert_eq!(invert_lightness(WHITE), DARK_SURFACE);
    }

    #[test]
    fn mid_gray_stays_near_the_middle() {
        // The lift slides the inversion a little toward light, so mid-gray comes out slightly lighter, not far off.
        let inverted = invert_lightness(Color::from_rgb(128, 128, 128));
        assert!(
            inverted.red().abs_diff(136) <= 1,
            "mid-gray should invert to about 136, got {}",
            inverted.red()
        );
    }

    #[test]
    fn grays_stay_distinguishable_after_inversion() {
        // A lift that's too small crushes the light end: white and #eeeeee both collapse to near-black, and the page
        // loses the banding it used for structure.
        let white = brightness(invert_lightness(WHITE));
        let near_white = brightness(invert_lightness(Color::from_rgb(0xee, 0xee, 0xee)));
        assert!(
            near_white - white >= 12,
            "white {white} and #eeeeee {near_white} should stay apart"
        );
    }

    #[test]
    fn black_lightens() {
        assert!(brightness(invert_lightness(BLACK)) > 200);
    }

    #[test]
    fn inversion_preserves_alpha() {
        let translucent = Color::from_rgba(200, 30, 90, 128);
        assert_eq!(invert_lightness(translucent).alpha(), 128);
    }

    #[test]
    fn inversion_roughly_preserves_hue() {
        // A red stays recognizably red: inverting lightness must not rotate hue into another family.
        let inverted = invert_lightness(Color::from_rgb(200, 30, 30));
        assert!(inverted.red() > inverted.green());
        assert!(inverted.red() > inverted.blue());
    }

    #[test]
    fn adjust_gray_snaps_near_black_grays_to_the_dark_surface_value() {
        assert_eq!(adjust_gray(Color::from_rgb(20, 20, 20)), DARK_SURFACE);
        // Not a gray: left alone even though it is dark.
        let dark_blue = Color::from_rgb(0, 0, 40);
        assert_eq!(adjust_gray(dark_blue), dark_blue);
        // Gray, but above the threshold: left alone.
        let mid_gray = Color::from_rgb(128, 128, 128);
        assert_eq!(adjust_gray(mid_gray), mid_gray);
    }

    #[test]
    fn contrast_adjustment_reaches_the_target_when_possible() {
        let backdrop = Color::from_rgb(20, 20, 20);
        let text = Color::from_rgb(40, 40, 40);
        assert!(text.contrast_ratio(backdrop) < 4.5);
        let adjusted = adjust_for_contrast(text, backdrop, 4.5);
        assert!(adjusted.contrast_ratio(backdrop) >= 4.5);
    }

    #[test]
    fn contrast_adjustment_leaves_adequate_colors_alone() {
        let backdrop = Color::from_rgb(20, 20, 20);
        assert_eq!(adjust_for_contrast(WHITE, backdrop, 4.5), WHITE);
    }

    #[test]
    fn a_fully_transparent_color_is_left_alone() {
        // Inverting something invisible only costs time, and it can turn a no-op fill into a visible one.
        let invisible = Color::from_rgba(0xff, 0xff, 0xff, 0);
        assert_eq!(
            resolve(invisible, ForceDarkRole::Background, &ForceDarkSettings::default()),
            invisible
        );
    }

    #[test]
    fn a_translucent_selection_is_judged_as_painted() {
        // Alpha-blind contrast flatters a translucent selection: its raw RGB clears the floor while its composite
        // over the dark surface doesn't. The judgment has to see what paints.
        let settings = ForceDarkSettings::default();
        let resolved = resolve(
            Color::from_rgba(140, 140, 140, 140),
            ForceDarkRole::Selection,
            &settings,
        );
        assert_eq!(resolved.alpha(), 140);
        assert!(
            DARK_SURFACE.blend(resolved).contrast_ratio(DARK_SURFACE) >= MINIMUM_VISIBLE_CONTRAST_RATIO,
            "painted selection landed at {:?}, contrast {}",
            DARK_SURFACE.blend(resolved),
            DARK_SURFACE.blend(resolved).contrast_ratio(DARK_SURFACE)
        );
    }

    #[test]
    fn a_pale_border_is_toned_down_against_the_dark_surface() {
        // A light-gray border passes the foreground rule untouched (its luma is above the threshold), so without a
        // darkening pass it glares against the darkened page. The pass steps it down until it reads as a border.
        let pale = Color::from_rgb(0xdd, 0xdd, 0xdd);
        let resolved = resolve(pale, ForceDarkRole::Border, &ForceDarkSettings::default());
        assert_ne!(resolved, pale);
        assert!(resolved.contrast_ratio(DARK_SURFACE) < MINIMUM_READABLE_CONTRAST_RATIO);
    }

    #[test]
    fn a_black_border_is_left_alone() {
        let black = Color::from_rgba(0, 0, 0, 200);
        assert_eq!(adjust_border_against_backdrop(black, DARK_SURFACE), black);
    }

    #[test]
    fn a_border_already_quiet_is_left_alone() {
        // Mid-gray against a light backdrop is nowhere near the readable mark, so nothing steps it down.
        let gray = Color::from_rgb(0x80, 0x80, 0x80);
        assert_eq!(
            adjust_border_against_backdrop(gray, Color::from_rgb(0xd0, 0xd0, 0xd0)),
            gray
        );
    }

    #[test]
    fn one_darkening_step_matches_blink_for_white() {
        // Blink hardcodes Color::Dark() of white as (171, 171, 171); the general formula has to agree with it.
        assert_eq!(darken(Color::from_rgb(255, 255, 255)), Color::from_rgb(171, 171, 171));
        // White on white has no contrast to shed, so it survives; the loop needs a backdrop it does contrast with.
        let stepped = adjust_border_against_backdrop(Color::from_rgb(255, 255, 255), Color::from_rgb(255, 255, 255));
        assert_eq!(stepped, Color::from_rgb(255, 255, 255));
        // Against the dark surface the loop keeps stepping down until the glare is gone.
        let against_dark = adjust_border_against_backdrop(Color::from_rgb(255, 255, 255), DARK_SURFACE);
        assert!(against_dark.red() <= 171);
        assert_eq!(against_dark.red(), against_dark.green());
        assert_eq!(against_dark.green(), against_dark.blue());
        assert!(against_dark.contrast_ratio(DARK_SURFACE) < MINIMUM_READABLE_CONTRAST_RATIO);
    }

    #[test]
    fn a_translucent_border_is_judged_as_painted() {
        // The raw RGB of a translucent border reads as glare while its composite doesn't; darkening it would
        // punish a border that already paints quiet.
        let quiet = Color::from_rgba(200, 200, 200, 100);
        assert_eq!(adjust_border_against_backdrop(quiet, DARK_SURFACE), quiet);
    }

    #[test]
    fn selection_contrast_honors_the_element_backdrop() {
        // A mid-gray page area doesn't invert under the background rule, so the selection must clear it, not the
        // dark surface color.
        let settings = ForceDarkSettings::default();
        let backdrop = Color::from_rgb(0x80, 0x80, 0x80);
        let resolved = resolve_against_backdrop(
            Color::from_rgb(0x66, 0x66, 0x66),
            ForceDarkRole::Selection,
            Some(backdrop),
            &settings,
        );
        assert!(resolved.contrast_ratio(backdrop) >= MINIMUM_VISIBLE_CONTRAST_RATIO);
    }

    #[test]
    fn a_translucent_backdrop_is_not_trusted() {
        // A non-opaque background paints as a blend with its ancestors, which this judgment can't see — so it
        // falls back to the stand-in rather than judging contrast against a color nobody painted.
        let settings = ForceDarkSettings::default();
        let translucent = Color::from_rgba(0xc0, 0xc0, 0xc0, 128);
        let transparent = Color::from_rgba(0xff, 0x00, 0x00, 0x00);
        for (color, role, backdrop) in [
            (Color::from_rgb(0x66, 0x66, 0x66), ForceDarkRole::Border, translucent),
            (Color::from_rgb(0x66, 0x66, 0x66), ForceDarkRole::Selection, translucent),
            (Color::from_rgb(0xdd, 0xdd, 0xdd), ForceDarkRole::Border, transparent),
        ] {
            assert_eq!(
                resolve_against_backdrop(color, role, Some(backdrop), &settings),
                resolve_against_backdrop(color, role, None, &settings)
            );
        }
    }

    #[test]
    fn selection_darkens_when_the_backdrop_stays_light() {
        // Against a backdrop the background rule leaves light, no lighter candidate can reach the floor — white
        // manages only ~1.8:1 here — so the search has to go the other way.
        let settings = thresholds(150, 255);
        let backdrop = Color::from_rgb(0xc0, 0xc0, 0xc0);
        let resolved = resolve_against_backdrop(
            Color::from_rgb(0xa0, 0xa0, 0xa0),
            ForceDarkRole::Selection,
            Some(backdrop),
            &settings,
        );
        assert!(
            resolved.contrast_ratio(backdrop) >= MINIMUM_VISIBLE_CONTRAST_RATIO,
            "selection landed at {resolved:?}, contrast {}",
            resolved.contrast_ratio(backdrop)
        );
    }

    #[test]
    fn selection_stays_visible_against_the_dark_surface() {
        // A white selection background inverts onto the dark surface color itself, where it would disappear; the
        // contrast floor lifts it back to visibility.
        let settings = ForceDarkSettings::default();
        assert_eq!(resolve(WHITE, ForceDarkRole::Background, &settings), DARK_SURFACE);
        let resolved = resolve(WHITE, ForceDarkRole::Selection, &settings);
        assert!(
            resolved.contrast_ratio(DARK_SURFACE) >= MINIMUM_VISIBLE_CONTRAST_RATIO,
            "selection landed at {resolved:?}, contrast {}",
            resolved.contrast_ratio(DARK_SURFACE)
        );
    }

    #[test]
    fn every_gradient_stop_is_resolved_on_its_own() {
        let stops = [WHITE, Color::from_rgb(0x80, 0x80, 0x80), BLACK];
        let settings = thresholds(255, 0);
        let resolved = ForceDarkResolver::new(settings).resolve_each(&stops, ForceDarkRole::Background);
        assert_eq!(resolved.len(), stops.len());
        for (before, after) in stops.iter().zip(&resolved) {
            assert_eq!(*after, resolve(*before, ForceDarkRole::Background, &settings));
        }
        // The ends swap places, so the gradient keeps its shape instead of flattening.
        assert!(brightness(resolved[0]) < brightness(resolved[2]));
    }

    #[test]
    fn gradient_stops_are_left_alone_for_role_none() {
        let stops = [WHITE, BLACK];
        assert_eq!(
            ForceDarkResolver::new(ForceDarkSettings::default()).resolve_each(&stops, ForceDarkRole::None),
            stops.to_vec()
        );
    }

    #[test]
    fn icon_sized_and_separator_sized_images_may_classify() {
        assert!(image_size_allows_classification(64.0, 64.0, (64, 64)));
        assert!(image_size_allows_classification(48.0, 20.0, (256, 256)));
        // A separator is narrow at the source, whatever it stretches to.
        assert!(image_size_allows_classification(300.0, 300.0, (8, 200)));
        assert!(image_size_allows_classification(1000.0, 4.0, (2000, 3)));
    }

    #[test]
    fn photo_sized_images_never_classify() {
        assert!(!image_size_allows_classification(65.0, 64.0, (256, 256)));
        assert!(!image_size_allows_classification(800.0, 600.0, (1024, 768)));
    }

    fn solid(n: usize, color: Color) -> Vec<Color> {
        vec![color; n]
    }

    #[test]
    fn a_flat_logo_is_inverted() {
        // One color fills every bucket sample, which is nothing like a photo. Near-neutral on purpose: a vivid logo
        // is spared by the saturation guard below, so this has to stay under it to reach the low-color-count rule.
        let samples = solid(200, Color::from_rgb(0x60, 0x70, 0x70));
        let features = features_from_samples(&samples, 0.0);
        assert!(features.is_colorful);
        assert!(features.saturated_pixel_ratio <= HIGH_SATURATION_RATIO);
        assert!(features.chromatic_pixel_ratio <= CHROMATIC_PIXEL_RATIO);
        assert!(should_filter(&features));
    }

    #[test]
    fn a_vivid_logo_keeps_its_colors() {
        // Inverting a limited palette swaps each color for its complement, so a saturated red would come back teal.
        let samples = solid(200, Color::from_rgb(0xd0, 0x10, 0x10));
        let features = features_from_samples(&samples, 0.0);
        assert!(features.saturated_pixel_ratio > HIGH_SATURATION_RATIO);
        assert!(!should_filter(&features));
    }

    #[test]
    fn a_light_asset_with_a_vivid_accent_keeps_its_colors() {
        // The light field dilutes the saturated ratio below the mark above, which is why that case has a lower one.
        let mut samples = solid(170, Color::from_rgb(0xf0, 0xf0, 0xf0));
        samples.extend(solid(30, Color::from_rgb(0xd0, 0x10, 0x10)));
        let features = features_from_samples(&samples, 0.0);
        assert!(features.high_luminance_ratio > HIGH_LUMINANCE_RATIO);
        assert!(features.saturated_pixel_ratio <= HIGH_SATURATION_RATIO);
        assert!(features.saturated_pixel_ratio > LOW_SATURATION_RATIO);
        assert!(!should_filter(&features));
    }

    #[test]
    fn a_muted_illustration_keeps_its_hue() {
        // Mid-tone hues carry meaning too, even though no pixel is vivid enough to count as saturated.
        let samples = solid(200, Color::from_rgb(0x50, 0x30, 0x40));
        let features = features_from_samples(&samples, 0.0);
        assert!(features.saturated_pixel_ratio <= LOW_SATURATION_RATIO);
        assert!(features.high_luminance_ratio <= HIGH_LUMINANCE_RATIO);
        assert!(features.chromatic_pixel_ratio > CHROMATIC_PIXEL_RATIO);
        assert!(!should_filter(&features));
    }

    #[test]
    fn a_photo_is_left_alone() {
        // Spread the samples over enough distinct buckets to read as photographic.
        let samples: Vec<Color> = (0..240)
            .map(|i: u32| Color::from_rgb((i * 7 % 256) as u8, (i * 13 % 256) as u8, (i * 29 % 256) as u8))
            .collect();
        let features = features_from_samples(&samples, 0.0);
        assert!(features.is_colorful);
        assert!(!should_filter(&features));
    }

    #[test]
    fn a_grayscale_icon_is_inverted() {
        let samples = solid(200, Color::from_rgb(0x64, 0x64, 0x64));
        let features = features_from_samples(&samples, 0.0);
        assert!(!features.is_colorful);
        assert!(should_filter(&features));
    }

    #[test]
    fn a_light_image_on_transparency_is_left_alone() {
        // Inverting this would darken the pixels that show, sinking them into the dark backdrop behind.
        let samples = solid(200, Color::from_rgb(0xf0, 0xf0, 0xf0));
        let features = features_from_samples(&samples, 0.5);
        assert!(features.high_luminance_ratio > 0.5);
        assert!(!should_filter(&features));
    }

    #[test]
    fn the_undecided_middle_is_left_alone() {
        // A photo that inverts is far worse than an icon left bright, so the ambiguous band declines.
        let features = ImageFeatures {
            color_buckets_ratio: 0.02,
            transparency_ratio: 0.0,
            high_luminance_ratio: 0.0,
            saturated_pixel_ratio: 0.0,
            chromatic_pixel_ratio: 0.0,
            is_colorful: true,
        };
        assert!(features.color_buckets_ratio > LOW_COLOR_COUNT[1]);
        assert!(features.color_buckets_ratio < HIGH_COLOR_COUNT[1]);
        assert!(!should_filter(&features));
    }

    #[test]
    fn transparency_alone_does_not_spare_a_dark_image() {
        // The guard needs both halves: transparent AND mostly light.
        let samples = solid(200, Color::from_rgb(0x10, 0x10, 0x10));
        let features = features_from_samples(&samples, 0.9);
        assert!(features.high_luminance_ratio < 0.5);
        assert!(should_filter(&features));
    }

    #[test]
    fn an_empty_sample_set_is_left_alone() {
        assert!(!should_filter(&features_from_samples(&[], 0.0)));
    }

    #[test]
    fn memoized_answers_are_those_of_a_fresh_resolver() {
        let settings = ForceDarkSettings::default();
        let mut resolver = ForceDarkResolver::new(settings);
        let colors = [
            WHITE,
            BLACK,
            Color::from_rgb(200, 30, 90),
            Color::from_rgb(0xef, 0xef, 0xef),
        ];
        for role in [
            ForceDarkRole::None,
            ForceDarkRole::Foreground,
            ForceDarkRole::Background,
            ForceDarkRole::Border,
            ForceDarkRole::Selection,
        ] {
            for color in colors {
                // Twice, so the second answer comes from the memo.
                assert_eq!(resolver.resolve(color, role), resolve(color, role, &settings));
                assert_eq!(resolver.resolve(color, role), resolve(color, role, &settings));
                for backdrop in [
                    Some(Color::from_rgb(0xc0, 0xc0, 0xc0)),
                    Some(Color::from_rgb(20, 20, 20)),
                    Some(WHITE),
                ] {
                    assert_eq!(
                        resolver.resolve_against_backdrop(color, role, backdrop),
                        resolve_against_backdrop(color, role, backdrop, &settings)
                    );
                }
            }
        }
    }
}
