/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::compositor::connection::CompositorConnection;
use crate::css::css_pixels::{CssPixelRect, CssPixels};
use crate::layout::replaced_sizing::SizeWithAspectRatio;
use crate::painting::display_list_resources::DisplayListResources;
use crate::painting::drawn_image::DrawnImage;
use crate::painting::image_content::ImageContent;
use crate::painting::replaced_paint_facts::ImagePaintFacts;
use libcompositing_rust::display_list::builder::RecordedDisplayList;
use libcompositing_rust::display_list::summary::draws_content_that_changes_beside_tape;
use libcompositing_rust::visual_context::VisualContextTree;
use libgfx_rust::image_frame::ImageFrameHandle;
use libgfx_rust::{Color, FloatPoint, FloatSize, IntSize};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// The captured image of an element, which a ::view-transition-old() or a ::view-transition-new() shows.
/// https://drafts.csswg.org/css-view-transitions-1/#capture-the-image
#[derive(Clone)]
pub struct ViewTransitionImage {
    pub(crate) frame: ImageFrameHandle,
    /// Where the frame lies relative to the top left of the element's border box, or of the snapshot containing block
    /// for the document element. It holds the ink overflow of the element as well, which stays outside of the box that
    /// shows the image.
    pub(crate) painted_area: CssPixelRect,
    /// How many pixels of the frame each device pixel of the element's own coordinates takes, across and down.
    pub(crate) raster_scale: FloatSize,
    pub(crate) recording: Arc<CapturedRecording>,
    pub(crate) frames_inside: Arc<Vec<CapturedFrame>>,
    pub(crate) still_images: Arc<CapturedStillImages>,
}

impl PartialEq for ViewTransitionImage {
    fn eq(&self, other: &Self) -> bool {
        self.frame == other.frame && self.painted_area == other.painted_area
    }
}

impl Eq for ViewTransitionImage {}

impl core::fmt::Debug for ViewTransitionImage {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("ViewTransitionImage")
            .field("frame", &self.frame)
            .field("painted_area", &self.painted_area)
            .finish_non_exhaustive()
    }
}

/// What a nested frame shows, which the image of an element that contains the frame shows as well.
#[derive(Clone)]
pub(crate) struct CapturedFrame {
    /// The compositor context of the frame.
    pub(crate) context_id: u64,
    pub(crate) image: ViewTransitionImage,
}

/// A capture of the image of an element, or of what a nested frame shows.
#[derive(Default)]
pub struct ViewTransitionCapture {
    /// The image, once it is captured.
    pub(crate) image: Option<ViewTransitionImage>,
    previous_image: Option<ViewTransitionImage>,
    is_of_nested_frame: bool,
    /// The [`PseudoElementType`](crate::css::selector::PseudoElementType) of the element that the image is of, or
    /// none for the element itself.
    pub(crate) pseudo_element: Option<u8>,
    /// The captures of the frames that the element contains, each with the compositor context of the frame.
    frames: Vec<(u64, Box<ViewTransitionCapture>)>,
}

impl ViewTransitionCapture {
    /// A capture of the image of an element, or of its `pseudo_element`, whose image was `previous_image`, if it was
    /// captured before.
    #[must_use]
    pub fn of_element(pseudo_element: Option<u8>, previous_image: Option<ViewTransitionImage>) -> Self {
        Self {
            pseudo_element,
            previous_image,
            ..Self::default()
        }
    }

    #[must_use]
    pub fn into_image(self) -> Option<ViewTransitionImage> {
        self.image
    }

    /// Takes the image captured before, if there is one.
    pub(crate) fn take_previous_image(&mut self) -> Option<ViewTransitionImage> {
        self.previous_image.take()
    }

    pub(crate) fn is_of_nested_frame(&self) -> bool {
        self.is_of_nested_frame
    }

    /// Adds the capture of what the frame that has the compositor context `context_id` shows, which is to be made before
    /// this one.
    pub(crate) fn add_frame(&mut self, context_id: u64) -> &mut Self {
        let previous_image = self.previous_image.as_ref().and_then(|image| {
            let previous = image.frames_inside.iter().find(|frame| frame.context_id == context_id);
            previous.map(|frame| frame.image.clone())
        });
        let capture = Self {
            previous_image,
            is_of_nested_frame: true,
            ..Self::default()
        };
        self.frames.push((context_id, Box::new(capture)));
        &mut self.frames.last_mut().expect("a frame was added").1
    }

    /// Takes the images of the frames inside, which are captured.
    pub(crate) fn take_frames(&mut self) -> Vec<CapturedFrame> {
        std::mem::take(&mut self.frames)
            .into_iter()
            .filter_map(|(context_id, capture)| {
                let image = capture.into_image()?;
                Some(CapturedFrame { context_id, image })
            })
            .collect()
    }
}

/// The still images that the image of an element shows. The compositor decodes those that its contexts draw, which is not
/// what a captured element does, so it is asked to for each capture. The element is captured again once it has.
#[derive(Default)]
pub(crate) struct CapturedStillImages {
    were_decoded: AtomicBool,
}

impl CapturedStillImages {
    pub(crate) fn request(connection: &CompositorConnection, resources: &DisplayListResources) -> Arc<Self> {
        let still_images = Arc::new(Self::default());
        for image in resources.with_vector_image_resources().images.values() {
            let DrawnImage::Encoded(image) = image else {
                continue;
            };
            // NB: An animated image has pixels from the start.
            if image.is_animated() {
                continue;
            }
            let still_images = still_images.clone();
            connection.decode_still_image(image, 1, move |is_decoded| {
                still_images.were_decoded.fetch_or(is_decoded, Ordering::Relaxed);
            });
        }
        still_images
    }

    /// Whether any of the images was decoded since this was last asked.
    pub(crate) fn take_were_decoded(&self) -> bool {
        self.were_decoded.swap(false, Ordering::Relaxed)
    }
}

/// What the image of an element was rasterized from.
pub(crate) struct CapturedRecording {
    pub(crate) display_list: RecordedDisplayList,
    pub(crate) tree: Arc<VisualContextTree>,
    pub(crate) scroll_offsets: Vec<FloatPoint>,
    pub(crate) root_group_color: Color,
    pub(crate) size: IntSize,
}

impl CapturedRecording {
    /// Whether rasterizing this makes the image that rasterizing `other` made.
    pub(crate) fn draws_the_same_as(&self, other: &Self) -> bool {
        self.size == other.size
            && self.root_group_color == other.root_group_color
            && self.scroll_offsets == other.scroll_offsets
            && self.display_list.command_runs == other.display_list.command_runs
            && self.display_list.bytes == other.display_list.bytes
            && self.tree.draws_contexts_as(
                &other.tree,
                self.display_list.command_runs.iter().map(|run| run.context),
            )
            && !draws_content_that_changes_beside_tape(&self.display_list.bytes)
    }
}

impl ViewTransitionImage {
    /// What the box that shows the image paints, with the natural width and height `natural_size` in CSS pixels.
    pub(crate) fn paint_facts(&self, natural_size: (f64, f64)) -> ImagePaintFacts {
        let (width, height) = (
            CssPixels::nearest_value_for(natural_size.0),
            CssPixels::nearest_value_for(natural_size.1),
        );
        ImagePaintFacts {
            natural: SizeWithAspectRatio::of_size(width, height),
            content: ImageContent::Captured(Arc::new(self.clone())),
            ..ImagePaintFacts::default()
        }
    }
}
