/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

pub use crate::css::css_enums::*;
use crate::css::css_pixels::CssPixels;
use crate::css::media_features::FfiViewportSize;
use crate::css::property_metadata::longhands_for_shorthand;
use crate::css::property_metadata::property_is_shorthand;
use crate::css::style_value::{
    CalculatedPayload, ImagePayload, RandomValueSharingPayload, ShorthandPayload, UrlPayload,
};
use crate::css::style_value::{RetainedStyleValueData, RetainedStyleValueDataList, StyleValueData};
use crate::css::style_value_arc::StyleValueArc;
use std::ffi::c_void;
use std::sync::OnceLock;

include!(concat!(env!("OUT_DIR"), "/length_units_generated.rs"));

/// The font metrics needed for font-relative length resolution, as unrounded
/// CSS pixel values.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq)]
pub struct FfiFontMetrics {
    pub font_size: f64,
    pub x_height: f64,
    pub cap_height: f64,
    pub zero_advance: f64,
    pub line_height: f64,
    /// https://drafts.csswg.org/css-values-4/#ic
    pub ideographic_advance: f64,
}

impl FfiFontMetrics {
    /// The metrics of a font whose x-height, cap height and advance of zero these are, beside the size and the line
    /// height that a style gives it.
    /// NB: Lengths resolve against fixed-point metrics, so an `ex` is not the font's floating-point x-height.
    pub fn new(font_size: f64, [x_height, cap_height, zero_advance]: [f32; 3], line_height: f64) -> Self {
        let fixed_point = |metric| CssPixels::nearest_value_for_f32(metric).to_double();
        Self {
            font_size,
            x_height: fixed_point(x_height),
            cap_height: fixed_point(cap_height),
            zero_advance: fixed_point(zero_advance),
            line_height,
            // NB: Where the advance of the CJK water ideograph cannot be determined, it is assumed to be 1em.
            ideographic_advance: font_size,
        }
    }

    /// The metrics with `ideographic_advance`, the advance of the CJK water ideograph in the font that renders it,
    /// where some font has a glyph for it.
    pub fn with_ideographic_advance(mut self, ideographic_advance: Option<f32>) -> Self {
        if let Some(advance) = ideographic_advance {
            self.ideographic_advance = CssPixels::nearest_value_for_f32(advance).to_double();
        }
        self
    }

    /// The metrics corresponding to the initial values of the font and line-height properties.
    pub fn initial() -> Self {
        // NB: The unit tests run without the fonts of a system.
        if cfg!(any(test, feature = "test-support")) {
            return Self::new(16.0, [8.0, 12.0, 8.0], 18.0);
        }
        crate::platform::font_plugin::FontPlugin::the().initial_font_metrics()
    }
}

/// What the lengths of a value resolve against.
#[repr(C)]
#[derive(Clone, Copy, PartialEq)]
pub struct FfiLengthResolutionContext {
    pub viewport_width: f64,
    pub viewport_height: f64,
    pub font_metrics: FfiFontMetrics,
    pub root_font_metrics: FfiFontMetrics,
    pub font_metrics_depend_on_viewport_metrics: bool,
    pub root_font_metrics_depend_on_viewport_metrics: bool,
    pub has_container_width_basis: bool,
    pub has_container_height_basis: bool,
    pub container_width_basis: f64,
    pub container_height_basis: f64,
    pub container_width_basis_depends_on_viewport_metrics: bool,
    pub container_height_basis_depends_on_viewport_metrics: bool,
    pub subject_inline_axis_is_horizontal: bool,
    /// Optional flag set to true whenever a resolution here consumed viewport metrics. Callers that report the
    /// dependency through their return value may leave this null.
    pub resolved_viewport_relative_length: *mut bool,
    /// https://drafts.csswg.org/css-viewport/#effective-zoom
    /// The effective zoom that absolute and viewport-relative lengths are multiplied by. The font metrics are those
    /// of fonts the effective zoom already applies to.
    pub zoom: f64,
}

/// A context with no viewport, font metrics or container basis, which tracks no viewport dependency.
impl Default for FfiLengthResolutionContext {
    fn default() -> Self {
        Self {
            viewport_width: 0.0,
            viewport_height: 0.0,
            font_metrics: FfiFontMetrics::default(),
            root_font_metrics: FfiFontMetrics::default(),
            font_metrics_depend_on_viewport_metrics: false,
            root_font_metrics_depend_on_viewport_metrics: false,
            has_container_width_basis: false,
            has_container_height_basis: false,
            container_width_basis: 0.0,
            container_height_basis: 0.0,
            container_width_basis_depends_on_viewport_metrics: false,
            container_height_basis_depends_on_viewport_metrics: false,
            subject_inline_axis_is_horizontal: false,
            resolved_viewport_relative_length: std::ptr::null_mut(),
            zoom: 1.0,
        }
    }
}

impl FfiLengthResolutionContext {
    /// The context of a viewport size, and of the metrics of a font and of the root element's font, each with whether
    /// they depend on the viewport. No container resolves container-relative lengths in it.
    pub fn new(
        (viewport_width, viewport_height): (f64, f64),
        (font_metrics, font_metrics_depend_on_viewport_metrics): (FfiFontMetrics, bool),
        (root_font_metrics, root_font_metrics_depend_on_viewport_metrics): (FfiFontMetrics, bool),
        subject_inline_axis_is_horizontal: bool,
    ) -> Self {
        Self {
            viewport_width,
            viewport_height,
            font_metrics,
            root_font_metrics,
            font_metrics_depend_on_viewport_metrics,
            root_font_metrics_depend_on_viewport_metrics,
            subject_inline_axis_is_horizontal,
            ..Default::default()
        }
    }

    /// The context for a value of no element, in a document with this viewport.
    /// https://drafts.csswg.org/css-values-4/#font-relative-lengths
    pub fn outside_an_element(viewport: FfiViewportSize) -> Self {
        // When used outside the context of an element (such as in media queries), the font-relative lengths units refer
        // to the metrics corresponding to the initial values of the font and line-height properties.
        let initial = (FfiFontMetrics::initial(), false);
        Self::new((viewport.width, viewport.height), initial, initial, true).with_viewport_as_container()
    }

    /// The context for a value of no element, which has no query container.
    /// https://drafts.csswg.org/css-conditional-5/#container-lengths
    pub fn with_viewport_as_container(self) -> Self {
        // If no eligible query container is available, then use the small viewport size for that axis.
        Self {
            has_container_width_basis: true,
            has_container_height_basis: true,
            container_width_basis: self.viewport_width,
            container_height_basis: self.viewport_height,
            container_width_basis_depends_on_viewport_metrics: true,
            container_height_basis_depends_on_viewport_metrics: true,
            ..self
        }
    }
}

/// Records a viewport metric dependency on the context's tracking flag, if one is set.
fn record_viewport_relative_length_resolution(context: &FfiLengthResolutionContext) {
    if context.resolved_viewport_relative_length.is_null() {
        return;
    }
    // SAFETY: Whoever gives a context a flag keeps the flag alive for as long as the context is used.
    unsafe { *context.resolved_viewport_relative_length = true };
}

/// Result of absolutizing a length.
pub struct AbsolutizedLength {
    /// False when the unit cannot be handled with the supplied context.
    pub handled: bool,
    /// False when the length was already absolute pixels and is unchanged.
    pub changed: bool,
    /// True when resolving consumed viewport metrics, either directly or
    /// through font metrics that depend on them.
    pub resolved_viewport_relative_length: bool,
    pub px: f64,
}

#[derive(Clone, Copy)]
pub enum LengthUnitKind {
    Px,
    Absolute { px_per_unit: f64 },
    FontRelative { metric: FontMetricSelector, root: bool },
    ViewportRelative { axis: ViewportAxis },
    ContainerRelative { axis: ContainerAxis },
}

#[derive(Clone, Copy)]
pub enum FontMetricSelector {
    FontSize,
    XHeight,
    CapHeight,
    ZeroAdvance,
    LineHeight,
    IdeographicAdvance,
}

#[derive(Clone, Copy)]
pub enum ViewportAxis {
    Width,
    Height,
    Inline,
    Block,
    Min,
    Max,
}

#[derive(Clone, Copy)]
pub enum ContainerAxis {
    Width,
    Height,
    Inline,
    Block,
    Min,
    Max,
}

#[inline]
pub fn px_length_unit() -> u8 {
    static PX: OnceLock<u8> = OnceLock::new();
    *PX.get_or_init(|| LENGTH_UNIT_NAMES.iter().position(|&name| name == "px").unwrap() as u8)
}

#[inline]
pub fn em_length_unit() -> u8 {
    static EM: OnceLock<u8> = OnceLock::new();
    *EM.get_or_init(|| LENGTH_UNIT_NAMES.iter().position(|&name| name == "em").unwrap() as u8)
}

#[inline]
pub fn ex_length_unit() -> u8 {
    static EX: OnceLock<u8> = OnceLock::new();
    *EX.get_or_init(|| LENGTH_UNIT_NAMES.iter().position(|&name| name == "ex").unwrap() as u8)
}

#[inline]
pub fn none_keyword() -> u16 {
    keyword::NONE
}

#[inline]
pub fn current_color_keyword() -> u16 {
    keyword::CURRENTCOLOR
}

pub fn absolute_length_to_px(value: f64, unit: u8) -> Option<f64> {
    match length_unit_kinds().get(unit as usize)? {
        LengthUnitKind::Px => Some(value),
        LengthUnitKind::Absolute { px_per_unit } => Some(value * px_per_unit),
        _ => None,
    }
}

pub fn length_unit_kinds() -> &'static [LengthUnitKind] {
    static KINDS: OnceLock<Vec<LengthUnitKind>> = OnceLock::new();
    KINDS.get_or_init(|| {
        LENGTH_UNIT_NAMES
            .iter()
            .zip(LENGTH_UNIT_CANONICAL_PX_RATIOS)
            .map(|(&name, ratio)| match name {
                "px" => LengthUnitKind::Px,
                "em" => LengthUnitKind::FontRelative {
                    metric: FontMetricSelector::FontSize,
                    root: false,
                },
                "rem" => LengthUnitKind::FontRelative {
                    metric: FontMetricSelector::FontSize,
                    root: true,
                },
                "ic" => LengthUnitKind::FontRelative {
                    metric: FontMetricSelector::IdeographicAdvance,
                    root: false,
                },
                "ric" => LengthUnitKind::FontRelative {
                    metric: FontMetricSelector::IdeographicAdvance,
                    root: true,
                },
                "ex" => LengthUnitKind::FontRelative {
                    metric: FontMetricSelector::XHeight,
                    root: false,
                },
                "rex" => LengthUnitKind::FontRelative {
                    metric: FontMetricSelector::XHeight,
                    root: true,
                },
                "cap" => LengthUnitKind::FontRelative {
                    metric: FontMetricSelector::CapHeight,
                    root: false,
                },
                "rcap" => LengthUnitKind::FontRelative {
                    metric: FontMetricSelector::CapHeight,
                    root: true,
                },
                "ch" => LengthUnitKind::FontRelative {
                    metric: FontMetricSelector::ZeroAdvance,
                    root: false,
                },
                "rch" => LengthUnitKind::FontRelative {
                    metric: FontMetricSelector::ZeroAdvance,
                    root: true,
                },
                "lh" => LengthUnitKind::FontRelative {
                    metric: FontMetricSelector::LineHeight,
                    root: false,
                },
                "rlh" => LengthUnitKind::FontRelative {
                    metric: FontMetricSelector::LineHeight,
                    root: true,
                },
                "vw" | "svw" | "lvw" | "dvw" => LengthUnitKind::ViewportRelative {
                    axis: ViewportAxis::Width,
                },
                "vh" | "svh" | "lvh" | "dvh" => LengthUnitKind::ViewportRelative {
                    axis: ViewportAxis::Height,
                },
                // https://drafts.csswg.org/css-values-4/#vi
                // Equal to 1% of the size of the large viewport size, small viewport size, large viewport size, and
                // dynamic viewport size (respectively) in the box’s inline axis.
                "vi" | "svi" | "lvi" | "dvi" => LengthUnitKind::ViewportRelative {
                    axis: ViewportAxis::Inline,
                },
                "vb" | "svb" | "lvb" | "dvb" => LengthUnitKind::ViewportRelative {
                    axis: ViewportAxis::Block,
                },
                "vmin" | "svmin" | "lvmin" | "dvmin" => LengthUnitKind::ViewportRelative {
                    axis: ViewportAxis::Min,
                },
                "vmax" | "svmax" | "lvmax" | "dvmax" => LengthUnitKind::ViewportRelative {
                    axis: ViewportAxis::Max,
                },
                "cqw" => LengthUnitKind::ContainerRelative {
                    axis: ContainerAxis::Width,
                },
                "cqh" => LengthUnitKind::ContainerRelative {
                    axis: ContainerAxis::Height,
                },
                "cqi" => LengthUnitKind::ContainerRelative {
                    axis: ContainerAxis::Inline,
                },
                "cqb" => LengthUnitKind::ContainerRelative {
                    axis: ContainerAxis::Block,
                },
                "cqmin" => LengthUnitKind::ContainerRelative {
                    axis: ContainerAxis::Min,
                },
                "cqmax" => LengthUnitKind::ContainerRelative {
                    axis: ContainerAxis::Max,
                },
                _ if ratio.is_finite() => LengthUnitKind::Absolute { px_per_unit: ratio },
                _ => unreachable!("unknown length unit without an absolute conversion ratio"),
            })
            .collect()
    })
}

/// Whether a length unit is font-relative or container-relative, the two
/// relativities that make a length depend on more than global information.
pub(crate) fn length_unit_is_font_or_container_relative(unit: u8) -> bool {
    matches!(
        length_unit_kinds().get(unit as usize),
        Some(LengthUnitKind::FontRelative { .. } | LengthUnitKind::ContainerRelative { .. })
    )
}

#[inline]
pub fn length_unit_is_container_relative(unit: u8) -> bool {
    matches!(
        length_unit_kinds().get(unit as usize),
        Some(LengthUnitKind::ContainerRelative { .. })
    )
}

#[inline]
pub fn length_unit_is_absolute(unit: u8) -> bool {
    matches!(
        length_unit_kinds().get(unit as usize),
        Some(LengthUnitKind::Px | LengthUnitKind::Absolute { .. })
    )
}

pub fn length_unit_is_absolute_or_local_font_relative(unit: u8) -> bool {
    matches!(
        length_unit_kinds().get(unit as usize),
        Some(LengthUnitKind::Px | LengthUnitKind::Absolute { .. } | LengthUnitKind::FontRelative { root: false, .. })
    )
}

pub fn select_font_metric(metrics: &FfiFontMetrics, metric: FontMetricSelector) -> f64 {
    match metric {
        FontMetricSelector::FontSize => metrics.font_size,
        FontMetricSelector::XHeight => metrics.x_height,
        FontMetricSelector::CapHeight => metrics.cap_height,
        FontMetricSelector::ZeroAdvance => metrics.zero_advance,
        FontMetricSelector::LineHeight => metrics.line_height,
        FontMetricSelector::IdeographicAdvance => metrics.ideographic_advance,
    }
}

/// Crate-visible length absolutization for the calc evaluation, which needs
/// the unrounded pixel result.
pub fn absolutize_length_for_calc(value: f64, unit: usize, context: &FfiLengthResolutionContext) -> AbsolutizedLength {
    absolutize_length(value, unit, context)
}

pub fn absolutize_length(value: f64, unit: usize, context: &FfiLengthResolutionContext) -> AbsolutizedLength {
    let kinds = length_unit_kinds();
    let unhandled = AbsolutizedLength {
        handled: false,
        changed: false,
        resolved_viewport_relative_length: false,
        px: 0.0,
    };
    let Some(kind) = kinds.get(unit) else {
        return unhandled;
    };
    // https://drafts.csswg.org/css-viewport/#zoom-property
    // To apply zoom, the used value of a CSS property is pre-multiplied (before any other steps in the used value
    // stage) by the used value of zoom for the element.
    // INTEROP: Lengths are zoomed as they compute instead, as other browsers do. Font-relative lengths resolve against
    //          font metrics that are zoomed already.
    let zoom = context.zoom;
    match *kind {
        LengthUnitKind::Px if zoom == 1.0 => AbsolutizedLength {
            handled: true,
            changed: false,
            resolved_viewport_relative_length: false,
            px: value,
        },
        LengthUnitKind::Px => AbsolutizedLength {
            handled: true,
            changed: true,
            resolved_viewport_relative_length: false,
            px: value * zoom,
        },
        LengthUnitKind::Absolute { px_per_unit } => AbsolutizedLength {
            handled: true,
            changed: true,
            resolved_viewport_relative_length: false,
            px: px_per_unit * value * zoom,
        },
        LengthUnitKind::FontRelative { metric, root } => {
            let metrics = if root {
                &context.root_font_metrics
            } else {
                &context.font_metrics
            };
            let depends_on_viewport = if root {
                context.root_font_metrics_depend_on_viewport_metrics
            } else {
                context.font_metrics_depend_on_viewport_metrics
            };
            if depends_on_viewport {
                record_viewport_relative_length_resolution(context);
            }
            AbsolutizedLength {
                handled: true,
                changed: true,
                resolved_viewport_relative_length: depends_on_viewport,
                px: value * select_font_metric(metrics, metric),
            }
        }
        LengthUnitKind::ViewportRelative { axis } => {
            record_viewport_relative_length_resolution(context);
            let basis = match axis {
                ViewportAxis::Width => context.viewport_width,
                ViewportAxis::Height => context.viewport_height,
                ViewportAxis::Inline => {
                    if context.subject_inline_axis_is_horizontal {
                        context.viewport_width
                    } else {
                        context.viewport_height
                    }
                }
                ViewportAxis::Block => {
                    if context.subject_inline_axis_is_horizontal {
                        context.viewport_height
                    } else {
                        context.viewport_width
                    }
                }
                ViewportAxis::Min => context.viewport_width.min(context.viewport_height),
                ViewportAxis::Max => context.viewport_width.max(context.viewport_height),
            };
            AbsolutizedLength {
                handled: true,
                changed: true,
                resolved_viewport_relative_length: true,
                px: basis * value / 100.0 * zoom,
            }
        }
        LengthUnitKind::ContainerRelative { axis } => {
            let physical_axis_basis = |width: bool| {
                if width {
                    context.has_container_width_basis.then_some((
                        context.container_width_basis,
                        context.container_width_basis_depends_on_viewport_metrics,
                    ))
                } else {
                    context.has_container_height_basis.then_some((
                        context.container_height_basis,
                        context.container_height_basis_depends_on_viewport_metrics,
                    ))
                }
            };
            let inline_is_width = context.subject_inline_axis_is_horizontal;
            let basis = match axis {
                ContainerAxis::Width => physical_axis_basis(true),
                ContainerAxis::Height => physical_axis_basis(false),
                ContainerAxis::Inline => physical_axis_basis(inline_is_width),
                ContainerAxis::Block => physical_axis_basis(!inline_is_width),
                ContainerAxis::Min | ContainerAxis::Max => {
                    match (physical_axis_basis(true), physical_axis_basis(false)) {
                        (Some((width, width_depends_on_viewport)), Some((height, height_depends_on_viewport))) => {
                            Some((
                                if matches!(axis, ContainerAxis::Min) {
                                    width.min(height)
                                } else {
                                    width.max(height)
                                },
                                width_depends_on_viewport || height_depends_on_viewport,
                            ))
                        }
                        _ => None,
                    }
                }
            };
            let Some((basis, depends_on_viewport)) = basis else {
                return unhandled;
            };
            if depends_on_viewport {
                record_viewport_relative_length_resolution(context);
            }
            AbsolutizedLength {
                handled: true,
                changed: true,
                resolved_viewport_relative_length: depends_on_viewport,
                px: basis * value / 100.0,
            }
        }
    }
}

/// https://drafts.css-houdini.org/css-properties-values-api/#computationally-independent
/// A property value is computationally independent if it can be converted into a computed value
/// using only the value of the property on the element, and "global" information that cannot be
/// changed by CSS.
///
/// Returns None for value types that must not reach computational-independence checks. A
/// container is likewise undecided when a nested value is unsupported, unless another nested value
/// already makes it dependent.
pub fn value_is_computationally_independent(value: &StyleValueData) -> Option<bool> {
    match value {
        StyleValueData::Keyword { .. } => {
            if value_is_css_wide_keyword(value) {
                return Some(false);
            }
            // NB: System colors are computationally independent, although the color scheme decides what they compute
            //     to, and so is light-dark():
            //     https://github.com/w3c/csswg-drafts/issues/12735
            // FIXME: Are there any other keywords which aren't computationally independent?
            Some(true)
        }
        StyleValueData::Length { unit, .. } => Some(!length_unit_is_font_or_container_relative(*unit)),
        // NB: anchor() and anchor-size() count as independent even though they carry a fallback value.
        StyleValueData::Anchor { .. } | StyleValueData::AnchorSize { .. } => Some(true),
        StyleValueData::TreeCountingFunction { .. } => Some(false),
        // The calculation tree decides natively; its style value leaves resolve through the
        // same decision, falling back for the types the core cannot decide.
        StyleValueData::Calculated(calculated_payload) => {
            let CalculatedPayload { rust_calculation, .. } = &**calculated_payload;
            Some(rust_calculation.node().is_computationally_independent(
                &|unit| !length_unit_is_font_or_container_relative(unit),
                &|retained| value_is_computationally_independent(retained.data()).unwrap_or_default(),
            ))
        }
        // FIXME: Consider sub-values once we support <custom-color-space> values
        StyleValueData::ColorInterpolationMethod { .. } => Some(true),
        StyleValueData::UnicodeRange { .. }
        | StyleValueData::GuaranteedInvalid
        | StyleValueData::PendingSubstitution { .. }
        | StyleValueData::CounterStyleSystem { .. }
        | StyleValueData::Unresolved { .. } => None,
        // Any other value is independent when all the values it holds are. A dependent child
        // decides the answer wherever it is, so the order of the children does not matter.
        _ => {
            let mut independent = Some(true);
            value.for_each_child(&mut |child| {
                if independent != Some(false) {
                    let answer = value_is_computationally_independent(child);
                    if answer != Some(true) {
                        independent = answer;
                    }
                }
            });
            independent
        }
    }
}

#[derive(Clone, Copy, Default)]
pub struct ExternalValueDependencies {
    pub uses_tree_counting_function: bool,
    pub container_relative_length_unit_mask: u8,
    pub has_unfixed_random_sharing: bool,
    /// The value draws a `random()` result, which the document's random base values decide.
    pub uses_random_function: bool,
    pub needs_document_base_url: bool,
    pub may_need_style_sheet_resource_context: bool,
    pub inheritance_dependent: bool,
    /// How much of the root element's font the value's root-relative lengths (`rem`, `rex`,
    /// `rcap`, `rch`, `ric` or `rlh`) resolve against, which the document element's font decides.
    pub root_font_reads: RootFontReads,
    /// The value holds a length relative to a metric of the first available font of the element
    /// or its parent (`ex`, `cap`, `ch` or `lh`), which a load of one of its faces moves.
    pub font_metric_relative_length: bool,
    /// The value resolves against the used color scheme: it holds `light-dark()` or a system color.
    pub color_scheme_dependent: bool,
    /// The value resolves against the device pixel ratio: it holds an `image-set()`, whose option
    /// is chosen for the ratio.
    pub device_pixel_ratio_dependent: bool,
    /// The axes of the viewport the value's viewport-relative lengths resolve against, as
    /// `VIEWPORT_WIDTH_AXIS` and `VIEWPORT_HEIGHT_AXIS` bits.
    pub viewport_axes: u8,
}

/// The `viewport_axes` bit of a length relative to the viewport's width.
pub const VIEWPORT_WIDTH_AXIS: u8 = 1 << 0;
/// The `viewport_axes` bit of a length relative to the viewport's height.
pub const VIEWPORT_HEIGHT_AXIS: u8 = 1 << 1;

/// The axes of the viewport `unit` resolves against, as `viewport_axes` bits: an inline or block
/// size, which the writing mode maps to an axis, and the smaller or larger size read either.
/// https://drafts.csswg.org/css-values-4/#viewport-relative-lengths
// NB: The small, large and dynamic viewports are the same size here, so their units read the same
//     axes.
pub(crate) fn viewport_length_unit_axes(unit: u8) -> u8 {
    let Some(name) = LENGTH_UNIT_NAMES.get(usize::from(unit)) else {
        return 0;
    };
    match *name {
        "vw" | "svw" | "lvw" | "dvw" => VIEWPORT_WIDTH_AXIS,
        "vh" | "svh" | "lvh" | "dvh" => VIEWPORT_HEIGHT_AXIS,
        "vi" | "svi" | "lvi" | "dvi" | "vb" | "svb" | "lvb" | "dvb" | "vmin" | "svmin" | "lvmin" | "dvmin" | "vmax"
        | "svmax" | "lvmax" | "dvmax" => VIEWPORT_WIDTH_AXIS | VIEWPORT_HEIGHT_AXIS,
        _ => 0,
    }
}

/// Which metrics of a first available font the lengths in `value` read: whether one is an `lh`,
/// relative to a line height, and whether one is an `ex`, `cap`, `ch` or `ic`, relative to a glyph metric.
pub fn font_metric_length_reads(value: &StyleValueData) -> (bool, bool) {
    let mut reads = (false, false);
    for_each_length_unit(value, &mut |unit| {
        if let Some(LengthUnitKind::FontRelative { metric, root: false }) = length_unit_kinds().get(usize::from(unit)) {
            match metric {
                FontMetricSelector::LineHeight => reads.0 = true,
                FontMetricSelector::FontSize => {}
                _ => reads.1 = true,
            }
        }
    });
    reads
}

/// Whether the lengths in `value` resolve against the font of the element holding it, and whether against its line
/// height as well. Those relative to the root element's font do so where `is_root_element`.
pub fn own_font_length_reads(value: &StyleValueData, is_root_element: bool) -> (bool, bool) {
    let mut reads = (false, false);
    for_each_length_unit(value, &mut |unit| {
        if let Some(LengthUnitKind::FontRelative { metric, root }) = length_unit_kinds().get(usize::from(unit))
            && (!root || is_root_element)
        {
            reads.0 = true;
            reads.1 |= matches!(metric, FontMetricSelector::LineHeight);
        }
    });
    reads
}

fn for_each_length_unit(value: &StyleValueData, callback: &mut dyn FnMut(u8)) {
    fn visit_calculation(node: &crate::css::calc::CalcNode, callback: &mut dyn FnMut(u8)) {
        if let crate::css::calc::CalcNode::Numeric(crate::css::calc::CalcNumericValue::Length { unit, .. }) = node {
            callback(*unit);
        }
        node.for_each_child(&mut |child| visit_calculation(child, callback));
    }
    match value {
        StyleValueData::Length { unit, .. } => callback(*unit),
        StyleValueData::Calculated(payload) => visit_calculation(payload.rust_calculation.node(), callback),
        // NB: A value that attr() substituted into stays wrapped as unresolved, carrying what it was parsed as.
        StyleValueData::Unresolved(payload) if payload.contains_attr_tainted_values => {
            if let Some(parsed) = payload.parsed_value.optional_data() {
                for_each_length_unit(parsed, callback);
            }
        }
        _ => {}
    }
    value.for_each_child(&mut |child| for_each_length_unit(child, callback));
}

/// Whether `unit` is relative to a metric of the element's or its parent's first available font,
/// rather than to its font size alone.
pub(crate) fn is_font_metric_relative_length_unit(unit: u8) -> bool {
    matches!(
        length_unit_kinds().get(usize::from(unit)),
        Some(LengthUnitKind::FontRelative { root: false, metric }) if !matches!(metric, FontMetricSelector::FontSize)
    )
}

/// How much of the root element's font a style resolves lengths against, ordered by what moves of
/// that font it resolves them again for. As the move of a root element's font, the least a style
/// must read of it to resolve its lengths again.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum RootFontReads {
    #[default]
    None,
    /// Its font size, as zoomed, through `rem` or `ric`. As a move, the size moved, and with it
    /// what every root-relative length resolves against.
    FontSize,
    /// A metric of its first available font, through `rex`, `rcap`, `rch`, `ric` or `rlh`, which a load
    /// of one of its faces moves without its size. As a move, only those metrics moved.
    Metrics,
}

impl RootFontReads {
    /// Whether a style reading this much of the root element's font resolves its lengths again
    /// when the font makes the move `moved`.
    pub fn reads_move(self, moved: RootFontReads) -> bool {
        self != RootFontReads::None && moved != RootFontReads::None && self >= moved
    }
}

/// How much of the root element's font `unit` is relative to.
pub(crate) fn root_font_reads_of_length_unit(unit: u8) -> RootFontReads {
    match length_unit_kinds().get(usize::from(unit)) {
        Some(LengthUnitKind::FontRelative {
            root: true,
            metric: FontMetricSelector::FontSize,
        }) => RootFontReads::FontSize,
        Some(LengthUnitKind::FontRelative { root: true, .. }) => RootFontReads::Metrics,
        _ => RootFontReads::None,
    }
}

pub fn container_relative_length_unit_bit(unit: u8) -> u8 {
    match LENGTH_UNIT_NAMES[unit as usize] {
        "cqw" => 1 << 0,
        "cqh" => 1 << 1,
        "cqi" => 1 << 2,
        "cqb" => 1 << 3,
        "cqmin" => 1 << 4,
        "cqmax" => 1 << 5,
        _ => 0,
    }
}

/// Which physical axes, width and height, the units of a `container_relative_length_unit_mask`
/// read the bases of, for a subject whose inline axis is or is not the horizontal one.
pub fn container_relative_axes_read(unit_mask: u8, subject_inline_axis_is_horizontal: bool) -> (bool, bool) {
    const CQW: u8 = 1 << 0;
    const CQH: u8 = 1 << 1;
    const CQI: u8 = 1 << 2;
    const CQB: u8 = 1 << 3;
    const CQMIN_OR_CQMAX: u8 = (1 << 4) | (1 << 5);
    let (width_axis, height_axis) = if subject_inline_axis_is_horizontal {
        (CQW | CQI, CQH | CQB)
    } else {
        (CQW | CQB, CQH | CQI)
    };
    (
        unit_mask & (width_axis | CQMIN_OR_CQMAX) != 0,
        unit_mask & (height_axis | CQMIN_OR_CQMAX) != 0,
    )
}

pub fn collect_external_value_dependencies(value: &StyleValueData) -> ExternalValueDependencies {
    fn collect_calculation(node: &crate::css::calc::CalcNode, dependencies: &mut ExternalValueDependencies) {
        match node {
            crate::css::calc::CalcNode::Numeric(crate::css::calc::CalcNumericValue::Length { unit, .. }) => {
                dependencies.container_relative_length_unit_mask |= container_relative_length_unit_bit(*unit);
                dependencies.root_font_reads = dependencies.root_font_reads.max(root_font_reads_of_length_unit(*unit));
                dependencies.font_metric_relative_length |= is_font_metric_relative_length_unit(*unit);
                dependencies.viewport_axes |= viewport_length_unit_axes(*unit);
            }
            crate::css::calc::CalcNode::Random { sharing, .. } => {
                dependencies.uses_random_function = true;
                collect(sharing.data(), dependencies);
            }
            crate::css::calc::CalcNode::NonMathFunction { value: sharing, .. } => {
                collect(sharing.data(), dependencies);
            }
            _ => {}
        }
        node.for_each_child(&mut |child| collect_calculation(child, dependencies));
    }

    fn collect(value: &StyleValueData, dependencies: &mut ExternalValueDependencies) {
        match value {
            StyleValueData::TreeCountingFunction { .. } => dependencies.uses_tree_counting_function = true,
            // https://drafts.csswg.org/css-color-4/#css-system-colors
            StyleValueData::Keyword { keyword } => {
                dependencies.color_scheme_dependent |=
                    crate::css::color_resolution::system_color_for_keyword(*keyword, false).is_some();
            }
            StyleValueData::Length { unit, .. } => {
                dependencies.container_relative_length_unit_mask |= container_relative_length_unit_bit(*unit);
                dependencies.root_font_reads = dependencies.root_font_reads.max(root_font_reads_of_length_unit(*unit));
                dependencies.font_metric_relative_length |= is_font_metric_relative_length_unit(*unit);
                dependencies.viewport_axes |= viewport_length_unit_axes(*unit);
            }
            StyleValueData::Image(image_payload) => {
                let ImagePayload {
                    url, resource_context, ..
                } = &**image_payload;
                dependencies.needs_document_base_url |= !url.is_empty() && !resource_context.has_base_url;
                dependencies.may_need_style_sheet_resource_context |= !url.is_empty();
            }
            StyleValueData::Url(url_payload) => {
                let UrlPayload { url, .. } = &**url_payload;
                if !url.is_empty() && !url.is_fragment() {
                    let needs_base_url =
                        liburl_rust::basic_parse(url.url_input(), liburl_rust::BasicParseOptions::new()).is_none();
                    dependencies.needs_document_base_url |= needs_base_url;
                    dependencies.may_need_style_sheet_resource_context |= needs_base_url;
                }
            }
            StyleValueData::Calculated(calculated_payload) => {
                let CalculatedPayload { rust_calculation, .. } = &**calculated_payload;
                collect_calculation(rust_calculation.node(), dependencies);
            }
            StyleValueData::RandomValueSharing(random_value_sharing_payload) => {
                dependencies.uses_random_function = true;
                dependencies.has_unfixed_random_sharing |=
                    random_value_sharing_payload.fixed_value.optional_data().is_none();
            }
            StyleValueData::ImageSet(_) => dependencies.device_pixel_ratio_dependent = true,
            StyleValueData::LightDark(_) => dependencies.color_scheme_dependent = true,
            _ => {}
        }
        value.for_each_child(&mut |child| collect(child, dependencies));
    }

    let mut dependencies = ExternalValueDependencies::default();
    collect(value, &mut dependencies);
    dependencies
}

/// The external dependencies of a value, or `None` for one whose computational independence is
/// not known, which only a value that never reaches computation has.
pub fn try_external_value_dependencies(value: &StyleValueData) -> Option<ExternalValueDependencies> {
    let mut dependencies = collect_external_value_dependencies(value);
    dependencies.inheritance_dependent =
        crate::css::style_value::value_depends_on_current_color(value) || !value_is_computationally_independent(value)?;
    Some(dependencies)
}

pub fn external_value_dependencies(value: &StyleValueData) -> ExternalValueDependencies {
    let mut dependencies = collect_external_value_dependencies(value);
    dependencies.inheritance_dependent = crate::css::style_value::value_depends_on_current_color(value)
        || !value_is_computationally_independent(value)
            .expect("computational independence requested for an unsupported value");
    dependencies
}

/// The random caching key a random function's `<random-value-sharing>` gives it, as its name and
/// whether its element is null: a sharing that names a `<dashed-ident>` is shared by every element,
/// as an `element-shared` one is.
/// https://drafts.csswg.org/css-values-5/#random-caching
pub fn random_caching_key(sharing: &StyleValueData) -> (&[u16], bool) {
    let StyleValueData::RandomValueSharing(random_value_sharing_payload) = sharing else {
        unreachable!("a random caching key is a random sharing's");
    };
    let RandomValueSharingPayload {
        has_name,
        name,
        element_shared,
        is_auto,
        ..
    } = &**random_value_sharing_payload;
    (if *has_name { name.units() } else { &[] }, *element_shared || !*is_auto)
}

/// Collects the element- or document-cached random sharing nodes reachable through the
/// recursively absolutized style-value graph.
pub fn collect_unfixed_random_sharings_in_value(value: &StyleValueData, sharings: &mut Vec<*const StyleValueData>) {
    match value {
        StyleValueData::Calculated(calculated_payload) => {
            let CalculatedPayload { rust_calculation, .. } = &**calculated_payload;
            crate::css::calc::collect_unfixed_random_sharings(rust_calculation.node(), sharings);
        }
        StyleValueData::RandomValueSharing(random_value_sharing_payload)
            if random_value_sharing_payload.fixed_value.optional_data().is_none() =>
        {
            if !sharings.contains(&std::ptr::from_ref(value)) {
                sharings.push(value);
            }
        }
        _ => value.for_each_child(&mut |child| collect_unfixed_random_sharings_in_value(child, sharings)),
    }
}

/// The per-longhand initial values as shared Rust value identities, parsed from Properties.json on
/// first use.
struct InitialValueTable {
    values: Box<[crate::css::style_value::RetainedStyleValueData]>,
    dependencies: Box<[ExternalValueDependencies]>,
}

// SAFETY: The entries reference immortal, immutable style values.
unsafe impl Send for InitialValueTable {}
unsafe impl Sync for InitialValueTable {}

fn initial_value_table() -> &'static InitialValueTable {
    use crate::css::property_metadata::{FIRST_LONGHAND_PROPERTY_ID, LAST_LONGHAND_PROPERTY_ID};
    use crate::css::style_value::RetainedStyleValueData;

    static TABLE: std::sync::OnceLock<InitialValueTable> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| {
        let values: Box<[_]> = (FIRST_LONGHAND_PROPERTY_ID..=LAST_LONGHAND_PROPERTY_ID)
            .map(|property| {
                crate::css::parser::value_parser::parse_initial_value(property).map_or_else(
                    RetainedStyleValueData::none,
                    |value| match crate::css::style_value_arc::StyleValueArc::is_unique(&value) {
                        // NB: The table holds the value for the rest of the process.
                        true => RetainedStyleValueData::from_arc(
                            crate::css::style_value_arc::StyleValueArc::into_immortal(value),
                        ),
                        false => RetainedStyleValueData::from_arc(value),
                    },
                )
            })
            .collect();
        let dependencies = values
            .iter()
            .map(|value| {
                value
                    .optional_data()
                    .map_or_else(Default::default, external_value_dependencies)
            })
            .collect();
        InitialValueTable { values, dependencies }
    })
}

/// Returns the initial value data of a longhand property.
pub fn initial_value(property_id: u16) -> Option<&'static crate::css::style_value::StyleValueData> {
    initial_value_table().values[longhand_index(property_id)].optional_data()
}

pub fn initial_value_data(property_id: u16) -> *const crate::css::style_value::StyleValueData {
    initial_value_handle(property_id).pointer()
}

pub fn initial_value_handle(property_id: u16) -> &'static crate::css::style_value::RetainedStyleValueData {
    &initial_value_table().values[longhand_index(property_id)]
}

pub fn initial_value_dependencies(property_id: u16) -> ExternalValueDependencies {
    initial_value_table().dependencies[longhand_index(property_id)]
}

pub fn longhand_index(property_id: u16) -> usize {
    usize::from(property_id - crate::css::property_metadata::FIRST_LONGHAND_PROPERTY_ID)
}

/// A longhand's initial value, which C++ property_initial_value() shares.
#[unsafe(no_mangle)]
pub extern "C" fn rust_style_metadata_initial_value(property_id: u16) -> *const c_void {
    initial_value_data(property_id).cast()
}

/// Whether a keyword resolves as a color during computed-value processing.
pub fn keyword_is_color(keyword: u16) -> bool {
    keyword == keyword::CURRENTCOLOR || crate::css::color_resolution::system_color_for_keyword(keyword, false).is_some()
}

/// The number of writing-mode and direction values represented in the
/// generated logical-property mapping tables.
pub const WRITING_MODE_COUNT: usize = 5;
pub const DIRECTION_COUNT: usize = 2;

/// Maps a logical alias longhand to its physical property for the given
/// writing mode and direction, or returns the property itself when it is not
/// a logical alias.
pub fn map_logical_alias_to_physical(property_id: u16, writing_mode: u8, direction: u8) -> u16 {
    use crate::css::property_metadata::{
        FIRST_LONGHAND_PROPERTY_ID, LAST_LONGHAND_PROPERTY_ID, LOGICAL_ALIAS_TO_PHYSICAL,
    };
    if !(FIRST_LONGHAND_PROPERTY_ID..=LAST_LONGHAND_PROPERTY_ID).contains(&property_id) {
        return property_id;
    }
    let longhand_index = (property_id - FIRST_LONGHAND_PROPERTY_ID) as usize;
    let index = (longhand_index * WRITING_MODE_COUNT + writing_mode as usize) * DIRECTION_COUNT + direction as usize;
    match LOGICAL_ALIAS_TO_PHYSICAL.get(index) {
        Some(&physical) if physical != 0 => physical,
        _ => property_id,
    }
}

/// FFI accessor for the parity test on the C++ side.
#[unsafe(no_mangle)]
pub extern "C" fn rust_map_logical_alias_to_physical(property_id: u16, writing_mode: u8, direction: u8) -> u16 {
    map_logical_alias_to_physical(property_id, writing_mode, direction)
}

/// Maps a physical longhand to its logical alias for the given writing mode
/// and direction, or returns the property itself when it has no logical alias.
pub fn map_physical_to_logical_alias(property_id: u16, writing_mode: u8, direction: u8) -> u16 {
    use crate::css::property_metadata::{
        FIRST_LONGHAND_PROPERTY_ID, LAST_LONGHAND_PROPERTY_ID, PHYSICAL_TO_LOGICAL_ALIAS,
    };
    if !(FIRST_LONGHAND_PROPERTY_ID..=LAST_LONGHAND_PROPERTY_ID).contains(&property_id) {
        return property_id;
    }
    let longhand_index = (property_id - FIRST_LONGHAND_PROPERTY_ID) as usize;
    let index = (longhand_index * WRITING_MODE_COUNT + writing_mode as usize) * DIRECTION_COUNT + direction as usize;
    match PHYSICAL_TO_LOGICAL_ALIAS.get(index) {
        Some(&logical) if logical != 0 => logical,
        _ => property_id,
    }
}

#[repr(C)]
pub struct FfiRandomBaseValue {
    pub source: *const c_void,
    pub value: f64,
}

/// Whether a value's absolutization is the identity, so the specified value
/// is already the computed value. Mirrors the value types that fall through
/// to the default arm of StyleValue::absolutized, plus keywords that resolve
/// to themselves: the currentcolor keyword computes to itself, and only
/// color keywords resolve to something else at computed-value time.
pub fn value_absolutization_is_identity(value: &StyleValueData) -> bool {
    match value {
        StyleValueData::Keyword { keyword } => *keyword == keyword::CURRENTCOLOR || !keyword_is_color(*keyword),
        StyleValueData::Number { .. }
        | StyleValueData::Integer { .. }
        | StyleValueData::String { .. }
        | StyleValueData::CustomIdent { .. }
        | StyleValueData::Percentage { .. }
        | StyleValueData::Flex { .. }
        | StyleValueData::UnicodeRange { .. } => true,
        StyleValueData::Url(url_payload) => {
            let UrlPayload { url, .. } = &**url_payload;
            url.is_empty() || url.is_fragment()
        }
        _ => false,
    }
}

/// Whether `value` is the canonical computed form of a fully-resolved opaque legacy sRGB color, which
/// computes to itself.
fn color_function_is_canonical_legacy_rgb(value: &StyleValueData) -> bool {
    let StyleValueData::ColorFunction(color_function) = value else {
        return false;
    };
    let channel_is_a_byte = |channel: &RetainedStyleValueData| {
        matches!(channel.optional_data(), Some(StyleValueData::Number { value })
            if (0.0..=255.0).contains(value) && value.fract() == 0.0)
    };
    color_function.color_base.has_color_type
        && color_function.color_base.color_type == crate::css::color_conversion::RGB
        && color_function.color_base.color_syntax == crate::css::value_codes::COLOR_SYNTAX_LEGACY
        && !color_function.has_name
        && color_function.origin_color.optional_data().is_none()
        && channel_is_a_byte(&color_function.channel_0)
        && channel_is_a_byte(&color_function.channel_1)
        && channel_is_a_byte(&color_function.channel_2)
        && matches!(color_function.alpha.optional_data(), Some(StyleValueData::Number { value }) if *value == 1.0)
}

/// Whether `value` is a scalar that reads nothing of any context and computes to itself where nothing
/// zooms it: a length in pixels, a percentage, a number, an opaque legacy color, or a keyword that is
/// no color and no CSS-wide keyword.
pub(crate) fn value_is_a_plain_scalar(value: &StyleValueData) -> bool {
    match value {
        StyleValueData::Length { unit, .. } => *unit == px_length_unit(),
        StyleValueData::Percentage { .. } | StyleValueData::Number { .. } | StyleValueData::Integer { .. } => true,
        StyleValueData::Keyword { keyword } => {
            *keyword != keyword::CURRENTCOLOR && !keyword_is_color(*keyword) && !value_is_css_wide_keyword(value)
        }
        _ => color_function_is_canonical_legacy_rgb(value),
    }
}

/// What is known of how a declared value computes from how it was written, for the winners it is
/// known of.
#[derive(Clone, Copy, Default)]
pub struct KnownComputation {
    /// The value computes to itself where nothing zooms it.
    pub to_itself: bool,
    /// The value is the initial value of a longhand that does not inherit, and depends on nothing.
    pub is_initial: bool,
}

/// Whether `value` computes to itself against the length context `length`, without looking any
/// further into it.
pub fn value_computes_to_itself(value: &StyleValueData, length: &FfiLengthResolutionContext) -> bool {
    length.zoom == 1.0 && value_absolutization_is_identity_where_nothing_zooms(value)
}

/// Whether `value` computes to itself where nothing zooms it: a length in pixels, or a value whose
/// absolutization is the identity.
pub(crate) fn value_absolutization_is_identity_where_nothing_zooms(value: &StyleValueData) -> bool {
    match value {
        StyleValueData::Length { unit, .. } => *unit == px_length_unit(),
        _ => value_absolutization_is_identity(value) || color_function_is_canonical_legacy_rgb(value),
    }
}

/// Properties with a dedicated computed-value rule in the native driver;
/// everything else computes as plain absolutization.
pub fn property_has_dedicated_compute_rule(property_id: u16) -> bool {
    use crate::css::property_metadata::property_id as prop;
    matches!(
        property_id,
        prop::_WEBKIT_TEXT_STROKE_WIDTH
            | prop::BACKGROUND_ATTACHMENT
            | prop::BACKGROUND_CLIP
            | prop::BACKGROUND_ORIGIN
            | prop::BACKGROUND_POSITION_X
            | prop::BACKGROUND_POSITION_Y
            | prop::BACKGROUND_REPEAT
            | prop::BACKGROUND_SIZE
            | prop::BORDER_BOTTOM_WIDTH
            | prop::BORDER_LEFT_WIDTH
            | prop::BORDER_RIGHT_WIDTH
            | prop::BORDER_TOP_WIDTH
            | prop::CONTAIN
            | prop::OUTLINE_WIDTH
            | prop::COLUMN_RULE_WIDTH
            | prop::ROW_RULE_WIDTH
            | prop::CORNER_BOTTOM_LEFT_SHAPE
            | prop::CORNER_BOTTOM_RIGHT_SHAPE
            | prop::CORNER_TOP_LEFT_SHAPE
            | prop::CORNER_TOP_RIGHT_SHAPE
            | prop::FONT_SIZE
            | prop::FONT_STYLE
            | prop::FONT_WEIGHT
            | prop::FONT_WIDTH
            | prop::FONT_FEATURE_SETTINGS
            | prop::FONT_VARIATION_SETTINGS
            | prop::LETTER_SPACING
            | prop::WORD_SPACING
            | prop::LINE_HEIGHT
            | prop::MATH_DEPTH
            | prop::POSITION_AREA
            | prop::TRANSFORM_ORIGIN
            | prop::ZOOM
    )
}

pub const LOGICAL_ALIAS_BIT: u8 = 1;
pub const PHYSICAL_TO_LOGICAL_BIT: u8 = 2;

pub fn table_row_bits(property_id: u16) -> u8 {
    use crate::css::property_metadata::{
        FIRST_LONGHAND_PROPERTY_ID, LAST_LONGHAND_PROPERTY_ID, longhand_is_logical_alias, property_is_in_logical_group,
    };
    if !(FIRST_LONGHAND_PROPERTY_ID..=LAST_LONGHAND_PROPERTY_ID).contains(&property_id) {
        return 0;
    }
    if longhand_is_logical_alias(property_id) {
        LOGICAL_ALIAS_BIT
    } else if property_is_in_logical_group(property_id) {
        PHYSICAL_TO_LOGICAL_BIT
    } else {
        0
    }
}

/// The background longhands whose lists are coordinated with the number of background-image layers when they compute.
pub const BACKGROUND_LAYER_LONGHANDS: [u16; 7] = {
    use crate::css::property_metadata::property_id as prop;
    [
        prop::BACKGROUND_ATTACHMENT,
        prop::BACKGROUND_CLIP,
        prop::BACKGROUND_ORIGIN,
        prop::BACKGROUND_POSITION_X,
        prop::BACKGROUND_POSITION_Y,
        prop::BACKGROUND_REPEAT,
        prop::BACKGROUND_SIZE,
    ]
};

/// Whether the engine computes a declared longhand's value directly: the longhand computes directly,
/// and the value reads nothing beyond the element's own font and the document's metrics.
pub fn value_computes_directly(
    property_id: u16,
    data: &StyleValueData,
    prepared_dependencies: Option<ExternalValueDependencies>,
) -> bool {
    use crate::css::property_metadata::property_id as prop;
    if !computes_directly(property_id) || computes_in_font_phases(property_id) {
        return false;
    }
    // The background layer longhands coordinate with the number of background-image layers,
    // which is the identity only where every one of them holds a single layer.
    if matches!(data, StyleValueData::ValueList { values, .. } if values.as_slice().len() != 1)
        && (property_id == prop::BACKGROUND_IMAGE || BACKGROUND_LAYER_LONGHANDS.contains(&property_id))
    {
        return false;
    }
    let Some(dependencies) = prepared_dependencies.or_else(|| try_external_value_dependencies(data)) else {
        return false;
    };
    // A value that is not computationally independent, such as a font-relative length or one
    // reading `currentcolor`, still computes directly: the context it absolutizes against is the
    // element's own, with the font of its drive or, for an element declaring no font longhand, its
    // parent's, and the table keeps its specified value for the groups as a drive's does.
    // The color property's own `currentcolor` is the inherited color, which the drive resolves.
    !((property_id == prop::COLOR && crate::css::style_value::value_depends_on_current_color(data))
        || dependencies.uses_tree_counting_function
        || dependencies.uses_random_function
        || dependencies.needs_document_base_url
        || dependencies.may_need_style_sheet_resource_context
        || dependencies.container_relative_length_unit_mask != 0)
}

/// Whether a longhand computes in the font or line-height phase of a drive.
pub fn computes_in_font_phases(property_id: u16) -> bool {
    use crate::css::property_metadata::FIRST_LONGHAND_PROPERTY_ID;
    static FONT_PHASES: OnceLock<Box<[bool]>> = OnceLock::new();
    let font_phases = FONT_PHASES.get_or_init(|| {
        let mut font_phases =
            vec![false; crate::css::property_metadata::NUMBER_OF_LONGHAND_PROPERTIES].into_boxed_slice();
        // NB: The font phase also computes writing-mode first, but writing-mode belongs to the remaining
        //     phase, so this reads the unmodified computation order up to color-scheme.
        let (_, color_scheme) = property_computation_phase_boundaries();
        for &property in &crate::css::property_metadata::property_computation_order()[..color_scheme] {
            font_phases[usize::from(property - FIRST_LONGHAND_PROPERTY_ID)] = true;
        }
        font_phases
    });
    font_phases[usize::from(property_id - FIRST_LONGHAND_PROPERTY_ID)]
}

/// Whether the engine computes a declared longhand directly: its computed value is its specified
/// value absolutized against the element's context, with nothing the longhand drive special-cases.
pub(crate) fn computes_directly(property_id: u16) -> bool {
    use crate::css::property_metadata::FIRST_LONGHAND_PROPERTY_ID;
    static DIRECT: OnceLock<Box<[bool]>> = OnceLock::new();
    let direct = DIRECT.get_or_init(|| {
        (0..crate::css::property_metadata::NUMBER_OF_LONGHAND_PROPERTIES)
            .map(|index| longhand_computes_directly(FIRST_LONGHAND_PROPERTY_ID + index as u16))
            .collect()
    });
    property_id
        .checked_sub(FIRST_LONGHAND_PROPERTY_ID)
        .and_then(|index| direct.get(usize::from(index)))
        .copied()
        .unwrap_or(false)
}

pub fn longhand_computes_directly(property_id: u16) -> bool {
    use crate::css::property_metadata::property_id as prop;
    let property_id = map_logical_alias_to_physical(property_id, 0, 0);
    // The background layer longhands coordinate with the number of background-image layers, which
    // the direct computation checks for itself.
    if property_id == prop::BACKGROUND_IMAGE || BACKGROUND_LAYER_LONGHANDS.contains(&property_id) {
        return true;
    }
    // Direct computation snaps line widths and normalizes transform-origin keywords
    // after resolving lengths.
    if is_line_width(property_id) || property_id == prop::TRANSFORM_ORIGIN {
        return true;
    }
    if property_has_dedicated_compute_rule(property_id) || computes_in_font_phases(property_id) {
        return false;
    }
    !matches!(
        property_id,
        // The drive computes these with rules of their own.
        prop::TEXT_EMPHASIS_POSITION
            | prop::TEXT_EMPHASIS_STYLE
            | prop::BORDER_SPACING
            | prop::BORDER_SHAPE
            | prop::OFFSET_ROTATE
            | prop::ANIMATION_RANGE_START
            | prop::ANIMATION_RANGE_END
            | prop::TEXT_ALIGN_LAST
            | prop::COLOR_SCHEME
            | prop::MATH_STYLE
            // The logical mapping of the element's own declarations reads these.
            | prop::DIRECTION
            | prop::WRITING_MODE
    )
}

/// Whether `property_id` computes as a width snapped as a border width, which the device pixel
/// ratio decides: a border, outline or column rule width, or a logical alias of one.
pub fn property_snaps_as_border_width(property_id: u16) -> bool {
    is_line_width(property_id)
        || (table_row_bits(property_id) & LOGICAL_ALIAS_BIT != 0
            && is_line_width(map_logical_alias_to_physical(property_id, 0, 0)))
}

pub fn is_line_width(property_id: u16) -> bool {
    use crate::css::property_metadata::property_id as prop;
    matches!(
        property_id,
        prop::BORDER_TOP_WIDTH
            | prop::BORDER_RIGHT_WIDTH
            | prop::BORDER_BOTTOM_WIDTH
            | prop::BORDER_LEFT_WIDTH
            | prop::OUTLINE_WIDTH
            | prop::COLUMN_RULE_WIDTH
            | prop::ROW_RULE_WIDTH
    )
}

pub fn compute_legacy_box_names(data: &StyleValueData) -> Option<StyleValueArc> {
    let computed_box = |value: &StyleValueData| {
        let StyleValueData::Keyword { keyword: name } = value else {
            return None;
        };
        let computed = match *name {
            keyword::BORDER => keyword::BORDER_BOX,
            keyword::PADDING => keyword::PADDING_BOX,
            keyword::CONTENT => keyword::CONTENT_BOX,
            _ => return None,
        };
        Some(RetainedStyleValueData::shared_keyword(computed).clone_retained())
    };
    let StyleValueData::ValueList {
        values,
        separator,
        collapsible,
    } = data
    else {
        return computed_box(data).map(RetainedStyleValueData::into_arc);
    };
    let values = values.as_slice();
    let mut changed = None;
    for (index, item) in values.iter().enumerate() {
        let Some(computed) = computed_box(item.data()) else {
            continue;
        };
        let items = changed.get_or_insert_with(|| {
            values
                .iter()
                .map(RetainedStyleValueData::clone_retained)
                .collect::<Vec<_>>()
        });
        items[index] = computed;
    }
    changed.map(|items| {
        StyleValueArc::new(StyleValueData::ValueList {
            values: RetainedStyleValueDataList::from_retained_values(items),
            separator: *separator,
            collapsible: *collapsible,
        })
    })
}

pub fn value_is_css_wide_keyword(value: &StyleValueData) -> bool {
    match value {
        StyleValueData::Keyword { keyword } => matches!(
            *keyword,
            keyword::INHERIT
                | keyword::INITIAL
                | keyword::UNSET
                | keyword::REVERT
                | keyword::REVERT_LAYER
                | keyword::REVERT_RULE
        ),
        _ => false,
    }
}

/// The expansion recursion over shared Rust value data. `has_style_sheet_context`
/// follows boundary values through CSS-wide propagation, while nested shorthand
/// values have no facade-local resource context.
pub fn expand_shorthands_with<Sink>(
    property_id: u16,
    data: &RetainedStyleValueData,
    has_style_sheet_context: bool,
    sink: &mut Sink,
) where
    Sink: FnMut(u16, &RetainedStyleValueData, bool),
{
    let value = data.data();
    let is_shorthand = property_is_shorthand(property_id);

    if is_shorthand
        && matches!(
            value,
            StyleValueData::Unresolved { .. } | StyleValueData::PendingSubstitution { .. }
        )
    {
        // If a shorthand property contains an arbitrary substitution function in its value, the
        // longhand properties it's associated with must instead be filled in with a special,
        // unobservable-to-authors pending-substitution value that indicates the shorthand
        // contains an arbitrary substitution function, and thus the longhand's value can't be
        // determined until after substituted.
        // https://drafts.csswg.org/css-values-5/#pending-substitution-value
        // Ensure we keep the longhand around until it can be resolved.
        sink(property_id, data, has_style_sheet_context);
        let pending = RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::PendingSubstitution {
            original_shorthand: property_id,
            original_shorthand_value: data.clone(),
        }));
        for &longhand in longhands_for_shorthand(property_id) {
            expand_shorthands_with(longhand, &pending, has_style_sheet_context, sink);
        }
        return;
    }

    if let StyleValueData::Shorthand(shorthand_payload) = value {
        let ShorthandPayload {
            sub_properties, values, ..
        } = &**shorthand_payload;
        for (&sub_property, sub_value) in sub_properties.as_slice().iter().zip(values.as_slice()) {
            expand_shorthands_with(sub_property, sub_value, false, sink);
        }
        return;
    }

    if is_shorthand {
        // ShorthandStyleValue was handled already, as were unresolved shorthands. That means the
        // only values we should see are the CSS-wide keywords, or the guaranteed-invalid value.
        // Both should be applied to our longhand properties. We do not directly set the longhand
        // because the longhands might have longhands of their own.
        assert!(value_is_css_wide_keyword(value) || matches!(value, StyleValueData::GuaranteedInvalid));
        for &longhand in longhands_for_shorthand(property_id) {
            expand_shorthands_with(longhand, data, has_style_sheet_context, sink);
        }
        return;
    }

    sink(property_id, data, has_style_sheet_context);
}

/// The positions of line-height and color-scheme in the property computation order, which split it
/// into the font, line-height, color-scheme and remaining phases.
pub fn property_computation_phase_boundaries() -> (usize, usize) {
    use crate::css::property_metadata::{property_computation_order, property_id as prop};

    static PHASE_BOUNDARIES: OnceLock<(usize, usize)> = OnceLock::new();
    let order = property_computation_order();
    *PHASE_BOUNDARIES.get_or_init(|| {
        let line_height = order
            .iter()
            .position(|&property_id| property_id == prop::LINE_HEIGHT)
            .expect("line-height must be in the property computation order");
        let color_scheme = order
            .iter()
            .position(|&property_id| property_id == prop::COLOR_SCHEME)
            .expect("color-scheme must be in the property computation order");
        assert_eq!(color_scheme, line_height + 1);
        (line_height, color_scheme)
    })
}

/// Which first available fonts the keyframe values of an element's effects resolve lengths against
/// a metric of: the element's own, its parent's for its font-size, or the document element's.
#[derive(Clone, Copy, Default)]
pub struct FontMetricReads {
    pub own: bool,
    pub parent: bool,
    pub root: bool,
}
