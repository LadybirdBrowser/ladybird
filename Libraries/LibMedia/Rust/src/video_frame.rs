/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2022-2026, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::color::coding_independent_code_points::{CodingIndependentCodePoints, MatrixCoefficients};
use crate::color::color_metadata::ColorMetadata;
use crate::gfx::{AlphaType, Size};
use crate::subsampling::Subsampling;
use crate::video_frame_metadata::{FramePlaneLayout, frame_plane_layout};
use crate::video_frame_pool::{VideoFrameStorage, validate_attached_video_frame_alpha};
use crate::video_surface::VideoSurface;
use ak::error::{Error, ErrorOr};
use ak::time::Duration;
use libcore_rust::anonymous_buffer::{AnonymousBuffer, duplicate_anonymous_buffer};
use libipc_rust::wire::{Decode, Encode};
use std::sync::Arc;

unsafe extern "C" {
    fn ladybird_media_process_next_video_frame_id() -> u64;
}

#[derive(Encode, Decode)]
pub enum VideoFramePixels {
    SharedMemory(AnonymousBuffer),
    Surface(Arc<VideoSurface>),
}

impl VideoFramePixels {
    // Gives the same pixels to send to another process, or to hold in another storage.
    pub fn duplicate(&self) -> ErrorOr<Self> {
        Ok(match self {
            Self::SharedMemory(buffer) => Self::SharedMemory(duplicate_anonymous_buffer(buffer)?),
            Self::Surface(surface) => Self::Surface(surface.clone()),
        })
    }
}

fn next_frame_id() -> u64 {
    // SAFETY: The counter is an atomic on the other side of the boundary.
    unsafe { ladybird_media_process_next_video_frame_id() }
}

// Alpha that is the luma of another picture, held in storage apart from the storage of this frame's colour.
#[derive(Clone)]
pub struct AttachedAlpha {
    pub storage: Arc<VideoFrameStorage>,
    pub bit_depth: u8,
}

pub struct VideoFrame {
    id: u64,
    timestamp: Duration,
    duration: Duration,
    size: Size<u32>,
    bit_depth: u8,
    subsampling: Subsampling,
    color_metadata: ColorMetadata,
    alpha_type: Option<AlphaType>,
    storage: Arc<VideoFrameStorage>,
    attached_alpha: Option<AttachedAlpha>,
}

impl VideoFrame {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        timestamp: Duration,
        duration: Duration,
        size: Size<u32>,
        bit_depth: u8,
        subsampling: Subsampling,
        mut color_metadata: ColorMetadata,
        storage: Arc<VideoFrameStorage>,
        alpha_type: Option<AlphaType>,
    ) -> Self {
        // Only a picture without chroma subsampling can hold RGB, so an identity matrix on any other is a mislabel.
        if color_metadata.cicp.matrix_coefficients() == MatrixCoefficients::Identity
            && subsampling != Subsampling::yuv444()
        {
            color_metadata
                .cicp
                .set_matrix_coefficients(MatrixCoefficients::Unspecified);
        }
        Self {
            id: next_frame_id(),
            timestamp,
            duration,
            size,
            bit_depth,
            subsampling,
            color_metadata,
            alpha_type,
            storage,
            attached_alpha: None,
        }
    }

    // Tells this frame apart from every other frame in this process, including ones whose storage it shares.
    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn timestamp(&self) -> Duration {
        self.timestamp
    }

    pub fn duration(&self) -> Duration {
        self.duration
    }

    pub fn end(&self) -> Duration {
        self.timestamp + self.duration
    }

    pub fn contains_timestamp(&self, timestamp: Duration) -> bool {
        timestamp >= self.timestamp && timestamp < self.end()
    }

    pub fn conservative_end_of(timestamp: Duration, duration: Duration) -> Duration {
        timestamp + duration.scaled_by(3, 2)
    }

    pub fn conservative_end(&self) -> Duration {
        Self::conservative_end_of(self.timestamp, self.duration)
    }

    pub fn size(&self) -> Size<u32> {
        self.size
    }

    pub fn width(&self) -> u32 {
        self.size().width()
    }

    pub fn height(&self) -> u32 {
        self.size().height()
    }

    pub fn bit_depth(&self) -> u8 {
        self.bit_depth
    }

    pub fn subsampling(&self) -> Subsampling {
        self.subsampling
    }

    pub fn color_metadata(&self) -> &ColorMetadata {
        &self.color_metadata
    }

    pub fn cicp(&self) -> &CodingIndependentCodePoints {
        &self.color_metadata.cicp
    }

    // How the frame's alpha relates to its colour. A frame without one is opaque.
    pub fn alpha_type(&self) -> Option<AlphaType> {
        self.alpha_type
    }

    pub fn attached_alpha(&self) -> Option<&AttachedAlpha> {
        self.attached_alpha.as_ref()
    }

    // The alpha type of a frame whose alpha is a plane of the storage that holds its colour.
    pub fn alpha_type_in_storage(&self) -> Option<AlphaType> {
        if self.attached_alpha.is_some() {
            return None;
        }
        self.alpha_type
    }

    // Makes a frame of this frame's pixels that is described by other color metadata.
    pub fn with_color_metadata(&self, color_metadata: ColorMetadata) -> Arc<VideoFrame> {
        let mut frame = VideoFrame::new(
            self.timestamp,
            self.duration,
            self.size,
            self.bit_depth,
            self.subsampling,
            color_metadata,
            self.storage.clone(),
            self.alpha_type,
        );
        frame.attached_alpha = self.attached_alpha.clone();
        Arc::new(frame)
    }

    // Makes a frame of this frame's colour with the luma of the other frame's picture attached as its alpha. Fails for
    // a frame that has alpha already, or pictures of different sizes.
    pub fn with_alpha_from(&self, alpha_frame: &VideoFrame, alpha_type: AlphaType) -> ErrorOr<Arc<VideoFrame>> {
        if alpha_frame.size() != self.size {
            return Err(Error::from_string_literal("A video frame and its alpha differ in size"));
        }
        self.with_attached_alpha(
            AttachedAlpha {
                storage: alpha_frame.storage().clone(),
                bit_depth: alpha_frame.bit_depth(),
            },
            alpha_type,
        )
    }

    pub fn with_attached_alpha(
        &self,
        attached_alpha: AttachedAlpha,
        alpha_type: AlphaType,
    ) -> ErrorOr<Arc<VideoFrame>> {
        if self.alpha_type.is_some() {
            return Err(Error::from_string_literal("Video frame has alpha already"));
        }
        // A surface and a buffer cannot be sampled together, and one decoder decodes both, so they only differ by
        // mistake.
        if self.storage.surface().is_some() != attached_alpha.storage.surface().is_some() {
            return Err(Error::from_string_literal(
                "A video frame and its alpha are not stored alike",
            ));
        }
        // The surfaces are sampled and read back as planes of one picture, padding included.
        if let (Some(surface), Some(alpha_surface)) = (self.storage.surface(), attached_alpha.storage.surface())
            && surface.size() != alpha_surface.size()
        {
            return Err(Error::from_string_literal(
                "A video frame and its alpha are in surfaces of different sizes",
            ));
        }
        validate_attached_video_frame_alpha(&attached_alpha.storage, self.size.to_type(), attached_alpha.bit_depth)?;

        let mut frame = VideoFrame::new(
            self.timestamp,
            self.duration,
            self.size,
            self.bit_depth,
            self.subsampling,
            self.color_metadata,
            self.storage.clone(),
            Some(alpha_type),
        );
        frame.attached_alpha = Some(attached_alpha);
        Ok(Arc::new(frame))
    }

    // How the planes of the frame's color, and of alpha that is held with it, lay out in the frame's buffer.
    pub fn plane_layout_in_buffer(&self) -> ErrorOr<FramePlaneLayout> {
        frame_plane_layout(
            self.size.to_type(),
            self.bit_depth,
            self.subsampling,
            self.alpha_type_in_storage().is_some(),
        )
    }

    // The surface holding the frame's pixels, null when they are in a buffer instead.
    pub fn surface(&self) -> Option<&Arc<VideoSurface>> {
        self.storage.surface()
    }

    // The buffer holding the frame's pixels, invalid when a surface holds them instead.
    pub fn pixel_buffer(&self) -> Option<&AnonymousBuffer> {
        self.storage.pixel_buffer()
    }

    pub fn storage(&self) -> &Arc<VideoFrameStorage> {
        &self.storage
    }
}
