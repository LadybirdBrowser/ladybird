/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The types the Compositor's endpoints carry, under the names the IPC compiler gives them: the ones it generates from
//! their .ipc declarations, the ones with a wire form of their own, and the endpoints it generates from
//! Services/Compositor/*.ipc for the messages that name Rust.

#![allow(non_camel_case_types)]

use crate::css_pixels::CssPixelPoint;
use crate::display_list::chunks::ChunkId;
use crate::display_list::commands::{CanvasId, CompositorContextId, ImageFrameResourceId, UniqueNodeId};
use crate::display_list::storage::PackedChunkSize;
use crate::visual_context::VisualContextTree;
use ak::time::MonotonicTime;
use libipc_rust::Attachment;
use libipc_rust::wire::{Decode, DecodeError, Decoder, Encode, EncodeError, Encoder, File};
use std::sync::Arc;

pub type Web_CompositorContextId = CompositorContextId;
pub type Compositing_CanvasId = CanvasId;

/// What an OffscreenCanvas knows its placeholder canvas by. It is random, so only who was handed it can commit frames to
/// the placeholder, and it outlives the connections to the compositor.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
pub struct Compositing_PlaceholderCanvasToken {
    pub high: u64,
    pub low: u64,
}

pub type Compositing_ImageFrameResourceId = ImageFrameResourceId;
pub type Compositing_WebGL_ImageSource = crate::webgl::ImageSource;
pub type Gfx_AlphaType = crate::display_list::canvas_2d_recorder::AlphaType;
pub type Web_UniqueNodeID = UniqueNodeId;
pub type Web_CSSPixelPoint = CssPixelPoint;
pub type Gfx_IntPoint = libgfx_rust::IntPoint;
pub type Gfx_FloatPoint = libgfx_rust::FloatPoint;
pub type Gfx_IntSize = libgfx_rust::IntSize;
pub type Gfx_FloatSize = libgfx_rust::FloatSize;
pub type Gfx_IntRect = libgfx_rust::IntRect;
pub type Gfx_FloatRect = libgfx_rust::FloatRect;
pub type Gfx_Color = libgfx_rust::Color;
pub type Compositing_VisualContextTree = Arc<VisualContextTree>;
pub type Compositing_RasterInsideContext = crate::display_list::raster_inside_context::RasterInsideContext;
pub type Compositing_ScrollStateSnapshot = crate::scrolling::ScrollStateSnapshot;
pub type Compositing_DisplayList = SharedDisplayList;
pub type Compositing_VideoFramePresentationPage = crate::video_frame_presentation_page::VideoFramePresentationPage;
pub type Media_VideoSinkHandle = crate::display_list::commands::VideoSinkHandle;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
pub struct Compositing_ScreenshotRequestId(pub u64);

pub type Gfx_TypefaceSource = libgfx_rust::typeface_source::TypefaceSource;
pub type Compositing_FontDescription = crate::font_description::FontDescription;

/// The pixels, which `ImageFrameHandle::receive()` maps.
pub type Gfx_DecodedImageFrame = libimagedecoderclient_rust::frame::DecodedImageFrame;

#[derive(Debug, Encode, Decode)]
pub struct Compositing_VideoFramePlanes {
    pub metadata: libmedia_rust::video_frame_metadata::VideoFrameMetadata,
    pub pixels: Core_AnonymousBuffer,
}

impl Compositing_VideoFramePlanes {
    pub fn layout(&self) -> Option<libmedia_rust::video_frame_metadata::FramePlaneLayout> {
        use libmedia_rust::gfx::AlphaType;
        use libmedia_rust::video_frame_metadata::frame_plane_layout;
        let m = &self.metadata;
        if !m.is_valid()
            || !m.color_metadata.cicp.is_valid_or_unspecified()
            || m.alpha_type == Some(AlphaType::Premultiplied)
            || m.attached_alpha_bit_depth.is_some()
            || (!m.subsampling.x() && m.subsampling.y())
        {
            return None;
        }
        let layout = frame_plane_layout(m.size, m.bit_depth, m.subsampling, m.alpha_type.is_some()).ok()?;
        let size = layout.y_size + layout.u_size + layout.v_size + layout.alpha_size;
        (self.pixels.size() == size as u64).then_some(layout)
    }
}

#[derive(Debug, Encode, Decode)]
pub struct Compositing_DisplayListImageFrameResource {
    pub id: ImageFrameResourceId,
    pub frame: Gfx_DecodedImageFrame,
}

/// How an animated image moves through its frames.
#[derive(Clone, Debug, Encode, Decode)]
pub struct Compositing_ImageAnimation {
    pub frame_durations_in_milliseconds: Vec<u32>,
    /// How often it moves through all of them, or 0 for one that goes on forever.
    pub loop_count: u32,
    /// Without it, the image stays on the frame it shows.
    pub start_time: Option<MonotonicTime>,
}

/// An image that the compositor has decoded while its display lists draw it.
#[derive(Debug, Encode, Decode)]
pub struct Compositing_EncodedImageResource {
    pub id: ImageFrameResourceId,
    /// The size of the image in its own pixels, of which the pixels it has at the time may be a reduction.
    pub natural_size: Gfx_IntSize,
    pub can_decode_at_reduced_sizes: bool,
    /// The bytes of the image file, which only the image decoder reads.
    pub encoded_data: Core_AnonymousBuffer,
    /// The image decoded already, if it is, or the first frame of an animated image, which always has it.
    pub pixels: Option<Gfx_DecodedImageFrame>,
    /// Only for an animated image.
    pub animation: Option<Compositing_ImageAnimation>,
}

/// Goes as whether it is valid, and as a bitmap if it is.
pub type Gfx_ShareableBitmap = Option<SharedBitmap>;

#[derive(Debug, Encode, Decode)]
pub struct SharedBitmap {
    pub pixels: File,
    pub size: Gfx_IntSize,
    /// The number of a `Gfx::BitmapFormat`.
    pub format: u32,
    /// The number of a `Gfx::AlphaType`.
    pub alpha_type: u32,
}

#[derive(Clone, Debug, PartialEq, Encode, Decode)]
pub struct Gfx_GpuDeviceIdentity {
    pub bytes: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub struct Gfx_DrmRenderNode {
    pub major: u32,
    pub minor: u32,
}

/// `Gfx::SharedImage` as C++ encoded it, which Rust hands on once.
#[derive(Debug, Default)]
pub struct Gfx_SharedImage {
    pub bytes: Vec<u8>,
    pub attachments: Vec<Attachment>,
}

impl Encode for Gfx_SharedImage {
    fn encode(&self, _: &mut Encoder) -> Result<(), EncodeError> {
        Err(EncodeError::InvalidValue("a shared image that is not handed over"))
    }

    fn encode_owned(self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        encoder.append_bytes(&self.bytes);
        for attachment in self.attachments {
            encoder.append_attachment(attachment);
        }
        Ok(())
    }
}

impl Decode for Gfx_SharedImage {
    fn decode(_: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        Err(DecodeError::InvalidValue("a shared image, which only C++ decodes"))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub struct Web_DevicePixelPoint {
    pub x: i32,
    pub y: i32,
}

#[allow(non_upper_case_globals)]
impl Web_UIEvents_KeyModifier {
    pub const Mod_PlatformCtrl: Self = if cfg!(target_os = "macos") {
        Self::Mod_Super
    } else {
        Self::Mod_Ctrl
    };
}

/// The name of the variant in kebab case, by which tests read it.
fn kebab_case_name(variant: impl core::fmt::Debug) -> String {
    let mut name = String::new();
    for character in format!("{variant:?}").chars() {
        if character.is_ascii_uppercase() && !name.is_empty() {
            name.push('-');
        }
        name.push(character.to_ascii_lowercase());
    }
    name
}

impl Web_InputRoutingDecision {
    pub fn name(self) -> String {
        kebab_case_name(self)
    }
}

impl Web_InputTraceStage {
    pub fn name(self) -> String {
        kebab_case_name(self)
    }
}

pub use libcore_rust::anonymous_buffer::AnonymousBuffer as Core_AnonymousBuffer;

/// `Compositing::DisplayList`: a display list on its way to the compositor. It names its chunks in paint order, and
/// carries the records and runs of those the compositor does not keep packed in shared memory, which the compositor
/// copies out of it, with what travels beside them.
#[derive(Debug, Encode, Decode)]
pub struct SharedDisplayList {
    pub chunks_in_paint_order: Vec<ChunkId>,
    pub packed_chunks: Core_AnonymousBuffer,
    /// The size of each chunk packed, in the order they are packed.
    pub packed_chunk_sizes: Vec<PackedChunkSize>,
    pub properties: Compositing_DisplayListProperties,
    pub async_scrolling_metadata: Option<Compositing_AsyncScrollingMetadata>,
}

impl Encode for ChunkId {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        encoder.encode(&self.0[0])?;
        encoder.encode(&self.0[1])
    }
}

impl Decode for ChunkId {
    const MIN_ENCODED_SIZE: usize = 2 * size_of::<u64>();

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        Ok(Self([decoder.decode()?, decoder.decode()?]))
    }
}

include!(concat!(env!("OUT_DIR"), "/AsyncScrollNodeStableID.rs"));
include!(concat!(env!("OUT_DIR"), "/CompositorLayerNode.rs"));
include!(concat!(env!("OUT_DIR"), "/CrossProcessId.rs"));
include!(concat!(env!("OUT_DIR"), "/InputEvent.rs"));
include!(concat!(env!("OUT_DIR"), "/InputRoutingDecision.rs"));
include!(concat!(env!("OUT_DIR"), "/InputTrace.rs"));
include!(concat!(env!("OUT_DIR"), "/KeyCode.rs"));
include!(concat!(env!("OUT_DIR"), "/MouseButton.rs"));
include!(concat!(env!("OUT_DIR"), "/RustOnlyTypes.rs"));
include!(concat!(env!("OUT_DIR"), "/TextEditingCommand.rs"));
include!(concat!(env!("OUT_DIR"), "/Types.rs"));
include!(concat!(env!("OUT_DIR"), "/UIOverlays.rs"));

include!(concat!(env!("OUT_DIR"), "/CompositorControlClientEndpoint.rs"));
include!(concat!(env!("OUT_DIR"), "/CompositorControlServerEndpoint.rs"));
include!(concat!(env!("OUT_DIR"), "/CompositorPresentationClientEndpoint.rs"));
include!(concat!(env!("OUT_DIR"), "/CompositorPresentationServerEndpoint.rs"));
include!(concat!(env!("OUT_DIR"), "/CompositorWebContentClientEndpoint.rs"));
include!(concat!(env!("OUT_DIR"), "/CompositorWebContentServerEndpoint.rs"));
include!(concat!(env!("OUT_DIR"), "/RenderClockClientEndpoint.rs"));
include!(concat!(env!("OUT_DIR"), "/RenderClockServerEndpoint.rs"));
