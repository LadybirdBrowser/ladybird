/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::painting::paint_read::PaintRead;
use crate::painting::record::trace::Observer;

use crate::css::css_pixels::CssPixelRect;
use crate::css::css_pixels::CssPixels;
use crate::layout::node_data::NodeSlotId;
use crate::painting::border_radii::BorderRadii;
use crate::painting::corner_shape::{CornerShapes, Insets, border_contour_path};
use crate::painting::display_list::commands::{PaintInnerBoxShadow, PaintOuterBoxShadow};
use crate::painting::force_dark::ForceDarkRole;
use crate::painting::record::PaintRecorder;
use libgfx_rust::path::Path;
use libgfx_rust::{Color, CornerRadii, FloatPoint, FloatRect, IntRect};

fn add_spread_distance_to_border_radius(border_radius: &mut i32, spread_distance: i32) {
    if *border_radius == 0 || spread_distance == 0 {
        return;
    }
    if *border_radius > spread_distance.abs() {
        *border_radius += spread_distance;
    } else {
        let r = *border_radius as f32 / spread_distance.abs() as f32;
        let base = r - 1.0;
        let cubed = if base == 0.0 { 0.0 } else { base * base * base };
        *border_radius = (*border_radius as f32 + spread_distance as f32 * (1.0 + cubed)) as i32;
    }
}

fn adjust_corners_for_spread_distance(corner_radii: &mut CornerRadii, spread_distance: i32) {
    add_spread_distance_to_border_radius(&mut corner_radii.top_left.horizontal_radius, spread_distance);
    add_spread_distance_to_border_radius(&mut corner_radii.top_left.vertical_radius, spread_distance);
    add_spread_distance_to_border_radius(&mut corner_radii.top_right.horizontal_radius, spread_distance);
    add_spread_distance_to_border_radius(&mut corner_radii.top_right.vertical_radius, spread_distance);
    add_spread_distance_to_border_radius(&mut corner_radii.bottom_right.horizontal_radius, spread_distance);
    add_spread_distance_to_border_radius(&mut corner_radii.bottom_right.vertical_radius, spread_distance);
    add_spread_distance_to_border_radius(&mut corner_radii.bottom_left.horizontal_radius, spread_distance);
    add_spread_distance_to_border_radius(&mut corner_radii.bottom_left.vertical_radius, spread_distance);
}

pub(crate) fn paint_box_shadow<O: Observer>(
    recorder: &mut PaintRecorder<'_, O>,
    paintable: NodeSlotId,
    bordered_content_rect: CssPixelRect,
    borderless_content_rect: CssPixelRect,
    border_radii: BorderRadii,
) {
    let layout_arena = recorder.source;
    let Some(style) = layout_arena.node_style_if_live(paintable) else {
        return;
    };
    let layers = style.effects().box_shadows.as_slice();
    if layers.is_empty() {
        return;
    }
    let current_color = style.current_color();
    paint_box_shadow_layers(
        recorder,
        paintable,
        bordered_content_rect,
        borderless_content_rect,
        border_radii,
        layers,
        current_color,
    );
}

pub(crate) struct BoxShadowLayerGeometry {
    pub offset_x: CssPixels,
    pub offset_y: CssPixels,
    pub blur_radius: CssPixels,
    pub spread_distance: CssPixels,
    pub content_rect: CssPixelRect,
}

pub(crate) fn box_shadow_layer_geometry(
    layer: &crate::css::computed_value_types::ComputedShadow,
    bordered_content_rect: CssPixelRect,
    borderless_content_rect: CssPixelRect,
) -> BoxShadowLayerGeometry {
    BoxShadowLayerGeometry {
        offset_x: CssPixels::from_raw(layer.offset_x),
        offset_y: CssPixels::from_raw(layer.offset_y),
        blur_radius: CssPixels::from_raw(layer.blur_radius),
        spread_distance: CssPixels::from_raw(layer.spread_distance),
        content_rect: if layer.is_inner() {
            borderless_content_rect
        } else {
            bordered_content_rect
        },
    }
}

pub(crate) fn outer_box_shadow_rect(geometry: &BoxShadowLayerGeometry, device_pixel_ratio: f64) -> IntRect {
    let converter = crate::painting::display_list::device_pixels::DevicePixelConverter::new(device_pixel_ratio);
    let device_content_rect = converter.rounded_device_rect(geometry.content_rect);
    let spread_distance = converter.rounded_device_pixels(geometry.spread_distance);
    let mut shadow_rect =
        device_content_rect.inflated_edges(spread_distance, spread_distance, spread_distance, spread_distance);
    shadow_rect.x += converter.rounded_device_pixels(geometry.offset_x);
    shadow_rect.y += converter.rounded_device_pixels(geometry.offset_y);
    shadow_rect
}

fn paint_box_shadow_layers<O: Observer>(
    recorder: &mut PaintRecorder<'_, O>,
    paintable: NodeSlotId,
    bordered_content_rect: CssPixelRect,
    borderless_content_rect: CssPixelRect,
    border_radii: BorderRadii,
    layers: &[crate::css::computed_value_types::ComputedShadow],
    current_color: u32,
) {
    let converter = recorder.converter;
    let corner_radii = border_radii.as_corners(&converter);
    let shadow_shapes = ShadowShapes::of(recorder, paintable, bordered_content_rect, corner_radii);

    // Force-dark judges a box shadow as a background, so a dark drop shadow stays dark rather than turning into a
    // light glow — as Blink's ResolveShadowColor does, passing DarkModeFilter::ElementRole::kBackground.
    // Box-shadow layers are ordered front-to-back, so we paint them in reverse.
    for layer in layers.iter().rev() {
        let geometry = box_shadow_layer_geometry(layer, bordered_content_rect, borderless_content_rect);
        let offset_x = converter.rounded_device_pixels(geometry.offset_x);
        let offset_y = converter.rounded_device_pixels(geometry.offset_y);
        let blur_radius = converter.float_device_pixels(geometry.blur_radius);
        let spread_distance = converter.rounded_device_pixels(geometry.spread_distance);
        if offset_x == 0 && offset_y == 0 && blur_radius == 0.0 && spread_distance == 0 {
            continue;
        }
        let color = Color(layer.color.resolve(current_color));
        // NB: A fully transparent shadow paints nothing. Frameworks like Tailwind leave such layers in every
        //     box-shadow list, so skipping them saves real work at raster time.
        if color.alpha() == 0 {
            continue;
        }
        let inner = layer.is_inner();
        let device_content_rect = converter.rounded_device_rect(geometry.content_rect);

        if let Some(shadow_shapes) = &shadow_shapes {
            let spread_shadow_shape = shadow_shapes.spread_shadow_shape(inner, spread_distance);
            recorder.recorder.paint_path_box_shadow(
                color,
                blur_radius,
                spread_distance as f32,
                FloatPoint {
                    x: offset_x as f32,
                    y: offset_y as f32,
                },
                if inner {
                    &shadow_shapes.inner
                } else {
                    &shadow_shapes.outer
                },
                spread_shadow_shape.as_ref(),
                inner,
                ForceDarkRole::Background,
            );
        } else if inner {
            let mut outer_shadow_rect = IntRect::new(
                device_content_rect.x + offset_x,
                device_content_rect.y + offset_y,
                device_content_rect.width,
                device_content_rect.height,
            );
            let mut inner_shadow_rect = outer_shadow_rect.inflated_edges(
                -spread_distance,
                -spread_distance,
                -spread_distance,
                -spread_distance,
            );

            if inner_shadow_rect.width < 0 {
                inner_shadow_rect.width = 0;
            }

            if inner_shadow_rect.height < 0 {
                inner_shadow_rect.height = 0;
            }

            let blur_margin = (blur_radius * 1.5).ceil() as i32;
            outer_shadow_rect = outer_shadow_rect.inflated_edges(
                blur_margin + offset_y,
                blur_margin + offset_x.abs(),
                blur_margin + offset_y.abs(),
                blur_margin + offset_x,
            );

            // https://drafts.csswg.org/css-backgrounds/#shadow-shape
            let padding_corner_radii = border_radii
                .shrunken(
                    borderless_content_rect.top() - bordered_content_rect.top(),
                    bordered_content_rect.right() - borderless_content_rect.right(),
                    bordered_content_rect.bottom() - borderless_content_rect.bottom(),
                    borderless_content_rect.left() - bordered_content_rect.left(),
                )
                .as_corners(&converter);

            let mut inner_shadow_corner_radii = padding_corner_radii;
            adjust_corners_for_spread_distance(&mut inner_shadow_corner_radii, -spread_distance);

            recorder.recorder.paint_inner_box_shadow(
                PaintInnerBoxShadow {
                    color,
                    blur_radius,
                    device_content_rect,
                    content_corner_radii: padding_corner_radii,
                    outer_shadow_rect,
                    inner_shadow_rect,
                    inner_shadow_corner_radii,
                },
                ForceDarkRole::Background,
            );
        } else {
            let shadow_rect = outer_box_shadow_rect(&geometry, recorder.inputs.device_pixels_per_css_pixel);
            if shadow_rect.is_empty() {
                continue;
            }

            let mut shadow_corner_radii = corner_radii;
            adjust_corners_for_spread_distance(&mut shadow_corner_radii, spread_distance);

            recorder.recorder.paint_outer_box_shadow(
                PaintOuterBoxShadow {
                    color,
                    blur_radius,
                    device_content_rect,
                    content_corner_radii: corner_radii,
                    shadow_rect,
                    shadow_corner_radii,
                },
                ForceDarkRole::Background,
            );
        }
    }
}

/// The shapes a box's shadows are cast from when they are not its rounded border and padding boxes: the shape outer
/// shadows are cast from, and the shape whose outside casts inner shadows.
struct ShadowShapes {
    outer: Path,
    inner: Path,
    // The contour the shapes trace when they come from `corner-shape`, which shapes each spread shadow as well.
    contour: Option<ShadowContour>,
}

struct ShadowContour {
    border_rect: FloatRect,
    corner_radii: CornerRadii,
    shapes: CornerShapes,
    border_widths: Insets,
}

impl ShadowShapes {
    fn of<O: Observer>(
        recorder: &PaintRecorder<'_, O>,
        paintable: NodeSlotId,
        border_box_rect: CssPixelRect,
        corner_radii: CornerRadii,
    ) -> Option<Self> {
        let converter = recorder.converter;
        // https://drafts.csswg.org/css-borders-4/#border-shape-shadow-interaction
        if let Some(border_shape) = crate::painting::border_shape::BorderShape::for_paintable(
            recorder.source,
            paintable,
            recorder.space_inside(paintable),
            &converter,
        ) {
            let (outer, inner) = border_shape.into_shadow_paths();
            return Some(Self {
                outer,
                inner,
                contour: None,
            });
        }
        // https://drafts.csswg.org/css-borders-4/#corner-shape-rendering
        // Each shadow of an element's box-shadow is shaped by the border contour path given the element and the inset
        // between its border edge and the shadow's edge.
        let style = recorder.source.node_style_if_live(paintable)?;
        let shapes = CornerShapes::of(style);
        if !shapes.needs_contour(corner_radii) {
            return None;
        }
        let border_rect = converter.rounded_device_rect(border_box_rect).to_float();
        let width = |width: CssPixels| f64::from(converter.rounded_device_pixels(width));
        let border_widths = Insets {
            top: width(style.border_top_width()),
            right: width(style.border_right_width()),
            bottom: width(style.border_bottom_width()),
            left: width(style.border_left_width()),
        };
        Some(Self {
            outer: border_contour_path(border_rect, corner_radii, shapes, Insets::default()),
            inner: border_contour_path(border_rect, corner_radii, shapes, border_widths),
            contour: Some(ShadowContour {
                border_rect,
                corner_radii,
                shapes,
                border_widths,
            }),
        })
    }

    /// The shape of a shadow with a spread distance, before its offset, when the shapes come from `corner-shape`.
    /// Otherwise, the player grows or shrinks the shape the shadow is cast from by the spread distance.
    fn spread_shadow_shape(&self, inner: bool, spread_distance: i32) -> Option<Path> {
        let contour = self.contour.as_ref()?;
        if spread_distance == 0 {
            return None;
        }
        // An outer shadow's edge lies outside the border edge by the spread distance, and an inner shadow's edge lies
        // inside the padding edge by it.
        let spread = f64::from(spread_distance);
        let insets = if inner {
            Insets {
                top: contour.border_widths.top + spread,
                right: contour.border_widths.right + spread,
                bottom: contour.border_widths.bottom + spread,
                left: contour.border_widths.left + spread,
            }
        } else {
            Insets {
                top: -spread,
                right: -spread,
                bottom: -spread,
                left: -spread,
            }
        };
        // NB: A spread that reaches past the middle of the box leaves no rect for the contour to trace, so the player
        //     grows or shrinks the shape instead.
        let rect = contour.border_rect;
        if f64::from(rect.width) - insets.left - insets.right <= 0.0
            || f64::from(rect.height) - insets.top - insets.bottom <= 0.0
        {
            return None;
        }
        Some(border_contour_path(
            contour.border_rect,
            contour.corner_radii,
            contour.shapes,
            insets,
        ))
    }
}
