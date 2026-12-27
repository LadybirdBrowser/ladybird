/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::css::css_pixels::{CssPixelSize, CssPixels};
use crate::layout::node_data::NodeSlotId;
use crate::painting::display_list::commands::DisplayListResourceId;
use crate::painting::host::{FfiLayerImageList, FfiVectorImageRenderRequest};
use crate::painting::record::publish::VectorImagesAtNewSizes;
use crate::painting::vector_image_cache::{FfiVectorImageKey, VectorImage};
use crate::painting::vector_image_records::VectorImageRecords;
use libgfx_rust::{AffineTransform, FloatRect, FloatSize, IntSize};
use std::sync::Arc;

pub(crate) const VECTOR_IMAGE_PLACEHOLDER_TAG: u64 = 1 << 63;

pub(crate) fn is_vector_image_placeholder(id: DisplayListResourceId) -> bool {
    id.0 & VECTOR_IMAGE_PLACEHOLDER_TAG != 0
}

pub(crate) fn vector_image_placeholder_index(id: DisplayListResourceId) -> usize {
    (id.0 & !VECTOR_IMAGE_PLACEHOLDER_TAG) as usize
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum VectorImageSource {
    Layer {
        owner: NodeSlotId,
        list: FfiLayerImageList,
        computed_index: u32,
    },
    ReplacedContent {
        owner: NodeSlotId,
    },
}

impl VectorImageSource {
    /// The box whose style the image is drawn with.
    pub(crate) fn owner(&self) -> NodeSlotId {
        match *self {
            Self::Layer { owner, .. } | Self::ReplacedContent { owner } => owner,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct VectorImageRenderRequest {
    pub source: VectorImageSource,
    css_width_raw: i32,
    css_height_raw: i32,
    raster_scale_bits: u32,
    /// What the SVG image shows, which the host renders it from: a request with the same image, size, scale and
    /// color scheme renders the same display list.
    image: Arc<VectorImage>,
    /// The color scheme the host renders the SVG image in.
    color_scheme: u8,
    classifies_for_force_dark: bool,
}

impl VectorImageRenderRequest {
    pub(crate) fn new(
        source: VectorImageSource,
        css_width: CssPixels,
        css_height: CssPixels,
        raster_scale: f32,
        image: Arc<VectorImage>,
        color_scheme: u8,
        classifies_for_force_dark: bool,
    ) -> Self {
        Self {
            source,
            css_width_raw: css_width.raw_value(),
            css_height_raw: css_height.raw_value(),
            raster_scale_bits: raster_scale.to_bits(),
            image,
            color_scheme,
            classifies_for_force_dark,
        }
    }

    /// The records the image is rendered as for the request, if that takes no host. Only the host classifies an image for
    /// force dark, each time a recording draws it.
    pub(crate) fn rendering_beside_host(
        &self,
        at_new_sizes: VectorImagesAtNewSizes,
    ) -> Option<Arc<VectorImageRecords>> {
        if self.classifies_for_force_dark {
            return None;
        }
        let key = FfiVectorImageKey {
            css_width: CssPixels::from_raw(self.css_width_raw),
            css_height: CssPixels::from_raw(self.css_height_raw),
            raster_scale: self.raster_scale(),
            color_scheme: self.color_scheme,
        };
        self.image.rendering_beside_host(&key, at_new_sizes)
    }

    pub(crate) fn raster_scale(&self) -> f32 {
        f32::from_bits(self.raster_scale_bits)
    }

    /// The request as the host reads it, which finds the image data of a layer's image among the style images of
    /// `host_tables`.
    pub(crate) fn to_ffi(&self, host_tables: Option<&crate::layout::HostTables>) -> FfiVectorImageRenderRequest {
        let (owner, is_replaced_content, layer_image_data) = match self.source {
            VectorImageSource::Layer {
                owner,
                list,
                computed_index,
            } => {
                let image_data = host_tables
                    .and_then(|tables| {
                        let style_images = tables.style_images.borrow();
                        style_images
                            .get(&owner)
                            .map(|images| images.layer_image_data(list, computed_index))
                    })
                    .unwrap_or(core::ptr::null_mut());
                (owner, false, image_data)
            }
            VectorImageSource::ReplacedContent { owner } => (owner, true, core::ptr::null_mut()),
        };
        FfiVectorImageRenderRequest {
            owner,
            is_replaced_content,
            layer_image_data,
            css_width: CssPixels::from_raw(self.css_width_raw),
            css_height: CssPixels::from_raw(self.css_height_raw),
            raster_scale: self.raster_scale(),
            color_scheme: self.color_scheme,
            classifies_for_force_dark: self.classifies_for_force_dark,
        }
    }
}

pub(crate) struct VectorImageRenderGeometry {
    pub css_width: CssPixels,
    pub css_height: CssPixels,
    pub raster_scale: f32,
    pub list_size: IntSize,
}

impl VectorImageRenderGeometry {
    pub(super) fn fit_view_box_to_object(&mut self, size: CssPixelSize) {
        let width = size.width.to_float();
        let height = size.height.to_float();
        if size.is_empty() || width * self.list_size.height as f32 == height * self.list_size.width as f32 {
            return;
        }
        let scale = self.list_size.width.max(self.list_size.height) as f32 / width.max(height);
        let viewport_dimension = |length: f32| {
            CssPixels::nearest_value_for_f32(length * scale / self.raster_scale).max(CssPixels::from_raw(1))
        };
        self.css_width = viewport_dimension(width);
        self.css_height = viewport_dimension(height);
        self.list_size.width = raster_dimension(self.css_width.to_float(), self.raster_scale);
        self.list_size.height = raster_dimension(self.css_height.to_float(), self.raster_scale);
    }
}

const MAXIMUM_RASTER_DIMENSION: i32 = 16384;

fn positive_scale_or_one(scale: f32) -> f32 {
    if scale.is_nan() || scale <= 0.0 { 1.0 } else { scale }
}

fn raster_dimension(local_size: f32, scale: f32) -> i32 {
    ((local_size * positive_scale_or_one(scale)).round() as i32).clamp(1, MAXIMUM_RASTER_DIMENSION)
}

pub(super) fn viewport_to_raster_transform(viewport: CssPixelSize, scale: f32) -> AffineTransform {
    let ratio = |length: CssPixels| {
        let extent = length.to_float() * scale;
        if extent > 0.0 && extent.fract() != 0.0 {
            raster_dimension(length.to_float(), scale) as f32 / extent
        } else {
            1.0
        }
    };
    AffineTransform::identity().scaled(ratio(viewport.width), ratio(viewport.height))
}

/// The geometry to render a vector image with, for a destination in CSS pixels and the scale from those to the
/// raster's pixels, which includes the device pixel ratio.
pub(crate) fn vector_image_render_geometry(
    dest_rect: FloatRect,
    accumulated_scale: FloatSize,
    has_active_view_box: bool,
    device_pixels_per_css_pixel: f32,
) -> VectorImageRenderGeometry {
    if has_active_view_box {
        // The image is rendered at one scale in both axes, since a viewport of other proportions than those of its
        // destination can change how the image is laid out.
        let scale = positive_scale_or_one(accumulated_scale.width.max(accumulated_scale.height))
            .min(MAXIMUM_RASTER_DIMENSION as f32 / dest_rect.width.max(dest_rect.height));
        let raster_size = IntSize {
            width: raster_dimension(dest_rect.width, scale),
            height: raster_dimension(dest_rect.height, scale),
        };
        // NB: The image lays out at the raster's size, so that its content lands on the raster's pixel grid exactly,
        //     but in CSS pixels of the device pixel ratio, so that what it measures in CSS pixels, like a non-scaling
        //     stroke, keeps its size at any device pixel ratio.
        let device_scale = positive_scale_or_one(device_pixels_per_css_pixel);
        return VectorImageRenderGeometry {
            css_width: CssPixels::nearest_value_for_f32(raster_size.width as f32 / device_scale),
            css_height: CssPixels::nearest_value_for_f32(raster_size.height as f32 / device_scale),
            raster_scale: device_scale,
            list_size: raster_size,
        };
    }
    let smallest_positive = CssPixels::from_raw(1);
    let maximum = CssPixels::from_integer(i64::from(MAXIMUM_RASTER_DIMENSION));
    let css_width = CssPixels::nearest_value_for_f32(dest_rect.width).clamp(smallest_positive, maximum);
    let css_height = CssPixels::nearest_value_for_f32(dest_rect.height).clamp(smallest_positive, maximum);
    let raster_scale = positive_scale_or_one(accumulated_scale.width.max(accumulated_scale.height));
    let maximum_raster_scale = MAXIMUM_RASTER_DIMENSION as f32 / css_width.max(css_height).to_float();
    let raster_scale = raster_scale.min(maximum_raster_scale);
    VectorImageRenderGeometry {
        css_width,
        css_height,
        raster_scale,
        list_size: IntSize {
            width: ((css_width.to_float() * raster_scale).round() as i32).max(1),
            height: ((css_height.to_float() * raster_scale).round() as i32).max(1),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list_size(width: f32, height: f32, scale_x: f32, scale_y: f32, has_active_view_box: bool) -> (i32, i32) {
        let geometry = vector_image_render_geometry(
            FloatRect::new(0.0, 0.0, width, height),
            FloatSize {
                width: scale_x,
                height: scale_y,
            },
            has_active_view_box,
            2.0,
        );
        (geometry.list_size.width, geometry.list_size.height)
    }

    #[test]
    fn vector_image_keeps_the_proportions_of_its_destination() {
        for has_active_view_box in [true, false] {
            assert_eq!(list_size(24.0, 12.0, 1.0, 1.0, has_active_view_box), (24, 12));
            assert_eq!(list_size(24.0, 12.0, 4.0, 4.0, has_active_view_box), (96, 48));
            assert_eq!(list_size(24.0, 12.0, 2.0, 3.0, has_active_view_box), (72, 36));
            assert_eq!(list_size(24.0, 12.0, 3.0, 0.5, has_active_view_box), (72, 36));
            assert_eq!(list_size(24.0, 12.0, 0.5, 0.25, has_active_view_box), (12, 6));
            assert_eq!(list_size(24.0, 12.0, f32::NAN, 2.0, has_active_view_box), (48, 24));
            assert_eq!(list_size(8192.0, 4096.0, 4.0, 4.0, has_active_view_box), (16384, 8192));
        }
    }
}
