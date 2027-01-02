/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::css::css_pixels::{CssPixelSize, CssPixels};
use crate::dom::node_ref::NodeRef;
use crate::html::decoded_image::{DecodedImageDataRef, DecodedImageKind};
use crate::html::image_hooks;
use crate::html::image_provider::image_data_shown_by_box;
use crate::layout::node_data::NodeSlotId;
use crate::painting::display_list::commands::DisplayListResourceId;
use crate::painting::host::FfiLayerImageList;
use crate::painting::record::publish::VectorImagesAtNewSizes;
use crate::painting::vector_image_cache::{FfiVectorImageKey, VectorImage, VectorImageKey};
use crate::painting::vector_image_records::VectorImageRecords;
use crate::render_state::{BegunRead, DocumentHost};
use crate::stage::MainThread;
use crate::stage::MayRunScript;
use crate::svg::svg_svg_element::active_view_box;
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
}

impl VectorImageRenderRequest {
    pub(crate) fn new(
        source: VectorImageSource,
        css_width: CssPixels,
        css_height: CssPixels,
        raster_scale: f32,
        image: Arc<VectorImage>,
        color_scheme: u8,
    ) -> Self {
        Self {
            source,
            css_width_raw: css_width.raw_value(),
            css_height_raw: css_height.raw_value(),
            raster_scale_bits: raster_scale.to_bits(),
            image,
            color_scheme,
        }
    }

    /// The records the image is rendered as for the request, if that takes no host.
    pub(crate) fn rendering_beside_host(
        &self,
        at_new_sizes: VectorImagesAtNewSizes,
    ) -> Option<Arc<VectorImageRecords>> {
        self.image.rendering_beside_host(&self.key(), at_new_sizes)
    }

    pub(crate) fn raster_scale(&self) -> f32 {
        f32::from_bits(self.raster_scale_bits)
    }

    fn key(&self) -> FfiVectorImageKey {
        FfiVectorImageKey {
            css_width: CssPixels::from_raw(self.css_width_raw),
            css_height: CssPixels::from_raw(self.css_height_raw),
            raster_scale: self.raster_scale(),
            color_scheme: self.color_scheme,
        }
    }

    /// The C++ HTML::DecodedImageData of the image in `document`, whose host is `host`, or none where the element of the
    /// box that draws it was removed since the recording.
    fn image_data(
        &self,
        main_thread: &MainThread<'_>,
        document: NodeRef,
        host: &DocumentHost,
        read: &BegunRead,
    ) -> Option<DecodedImageDataRef> {
        match self.source {
            VectorImageSource::Layer {
                owner,
                list,
                computed_index,
            } => host
                .host_tables()
                .style_images
                .borrow()
                .get(&owner)?
                .layer_image_data(list, computed_index),
            VectorImageSource::ReplacedContent { owner } => {
                image_data_shown_by_box(main_thread, document, host, read, owner)
            }
        }
    }

    /// Has the image's document render the image for the request, and answers its records, which that document keeps, or
    /// none where the image has nothing to show.
    pub(crate) fn render(
        &self,
        main_thread: &mut MayRunScript<'_>,
        document: NodeRef,
        host: &DocumentHost,
        read: &BegunRead,
    ) -> Option<Arc<VectorImageRecords>> {
        let image_data = self.image_data(main_thread, document, host, read)?;
        if image_data.facts().kind != DecodedImageKind::Vector {
            return None;
        }
        records_rendered_for(main_thread, image_data, &self.key())
    }
}

/// Has the document of an SVG image render the image for `dest_rect`, outside of a recording and at one device pixel per
/// CSS pixel. Answers the records and the size they cover, or none where the image has nothing to show.
pub(crate) fn render_vector_image(
    main_thread: &mut MayRunScript<'_>,
    image_data: DecodedImageDataRef,
    dest_rect: FloatRect,
    color_scheme: u8,
) -> Option<(Arc<VectorImageRecords>, IntSize)> {
    let root = image_data.svg_root(main_thread)?;
    let has_active_view_box = active_view_box(main_thread, root).is_some();
    let unscaled = FloatSize {
        width: 1.0,
        height: 1.0,
    };
    let geometry = vector_image_render_geometry(dest_rect, unscaled, has_active_view_box, 1.0);
    let key = FfiVectorImageKey {
        css_width: geometry.css_width,
        css_height: geometry.css_height,
        raster_scale: geometry.raster_scale,
        color_scheme,
    };
    Some((records_rendered_for(main_thread, image_data, &key)?, geometry.list_size))
}

/// Has the document of an SVG image render the image for the key, and answers its records, which that document keeps, or
/// none where the image has nothing to show.
fn records_rendered_for(
    main_thread: &mut MayRunScript<'_>,
    image_data: DecodedImageDataRef,
    key: &FfiVectorImageKey,
) -> Option<Arc<VectorImageRecords>> {
    let image_host = (image_hooks::hooks(main_thread).render_vector_image.get(main_thread))(image_data, key);
    // SAFETY: The host is that of the image's document, which outlives the recording that draws the image, or null.
    let image_host = unsafe { image_host.cast::<DocumentHost>().as_ref() }?;
    image_host.vector_image(&VectorImageKey::of(key))
}

pub(crate) struct VectorImageRenderGeometry {
    pub css_width: CssPixels,
    pub css_height: CssPixels,
    pub raster_scale: f32,
    pub list_size: IntSize,
}

impl VectorImageRenderGeometry {
    pub(super) fn fit_view_box_to_object(&mut self, object_size: FloatSize) {
        let (width, height) = (f64::from(object_size.width), f64::from(object_size.height));
        if object_size.is_empty()
            || width * f64::from(self.list_size.height) == height * f64::from(self.list_size.width)
        {
            return;
        }
        let scale = f64::from(self.list_size.width.max(self.list_size.height)) / width.max(height);
        let viewport_dimension = |length: f64| {
            CssPixels::nearest_value_for(length * scale / f64::from(self.raster_scale)).max(CssPixels::from_raw(1))
        };
        self.css_width = viewport_dimension(width);
        self.css_height = viewport_dimension(height);
        self.list_size.width = raster_dimension(self.css_width.to_float(), self.raster_scale);
        self.list_size.height = raster_dimension(self.css_height.to_float(), self.raster_scale);
    }
}

pub(crate) const MAXIMUM_RASTER_DIMENSION: i32 = 16384;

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

    #[test]
    fn vector_image_is_laid_out_at_the_proportions_of_its_object() {
        let viewport = |raster: (f32, f32), object: (f32, f32)| {
            let unscaled = FloatSize {
                width: 1.0,
                height: 1.0,
            };
            let mut geometry =
                vector_image_render_geometry(FloatRect::new(0.0, 0.0, raster.0, raster.1), unscaled, true, 1.0);
            geometry.fit_view_box_to_object(FloatSize {
                width: object.0,
                height: object.1,
            });
            (geometry.css_width.to_float(), geometry.css_height.to_float())
        };
        assert_eq!(viewport((455.0, 1210.0), (455.0, 1210.0)), (455.0, 1210.0));
        assert_eq!(viewport((80.0, 60.0), (80.8, 60.6)), (80.0, 60.0));
        assert_eq!(viewport((100.0, 100.0), (100.0, 50.0)), (100.0, 50.0));
        assert_eq!(viewport((4000.0, 100.0), (4000.0, 1.0)), (4000.0, 1.0));
        assert_eq!(viewport((100.0, 20.40625), (100.0, 20.40625)), (100.0, 20.40625));
    }
}
