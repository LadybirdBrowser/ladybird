/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The window server: the compositor of the system, which shows the remote layers that this process commits frames
//! into, and which shows by itself what a frame leaves to it, such as the tiles of painted layers, canvases and videos,
//! instead of having them composited into the frame. A presentation has one window server. A remote layer of it shows
//! one of the root contexts that belong to the layer, such as those of the tabs of a browser window.

#[cfg(target_os = "macos")]
mod core_animation;
#[cfg(windows)]
mod direct_composition;
#[cfg(any(target_os = "macos", windows))]
mod shown_sublayers;

#[cfg(target_os = "macos")]
pub use core_animation::{IOSurface, IOSurfaceRef};
#[cfg(windows)]
pub use direct_composition::{SharedTexture, can_show_surfaces_shared_with_it};

use crate::raster_host::{
    ContentLightLevelInformation, FrameHandOff, LiveContent, MasteringDisplayColorVolume, RasterHost,
};
use crate::surfaces::presentable_surface::{PresentableSurface, PresentableSurfaceLease};
use libcompositing_rust::display_list::commands::CanvasId;
use libcompositing_rust::display_list::layers::WindowServerCompositing;
use libcompositing_rust::display_list::window_server_placement::{WindowServerBackdropFilters, WindowServerPlacement};
use libcompositing_rust::ipc_types::Compositing_RemoteLayerHostHandle;
use libgfx_rust::{AffineTransform, Color, CornerRadii, FloatRect, IntRect, IntSize};
use libmedia_rust::gfx::AlphaType;
use libmedia_rust::video_frame::VideoFrame;
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::Arc;

/// The window server of a presentation.
pub trait WindowServer {
    /// What it composites by itself of the layers of the frames its remote layers show.
    fn compositing(&self) -> WindowServerCompositing;
    /// When a frame shown in one of its remote layers can be handed to it.
    fn frame_hand_off(&self) -> FrameHandOff;
    fn create_remote_layer(&self) -> Option<Rc<dyn RemoteLayer>>;
    /// While held, what every remote layer of the window server shows changes nowhere on screen, and changes all at
    /// once when released.
    fn hold_changes_on_screen(&self);
    fn release_changes_held_off_screen(&self);
}

/// A layer that this process commits frames into, and that the presentation shows in a view of its own by the layer's
/// host handle, so that frames reach the screen without passing through the presentation.
pub trait RemoteLayer {
    fn host_handle(&self) -> Compositing_RemoteLayerHostHandle;
    /// Whether the layer can show the media as it is, placed and clipped as the frame would draw it.
    fn can_show(&self, placement: &WindowServerPlacement, media: MediaToShow<'_>) -> bool;
    /// Shows the part of the store that the frame was painted into, at the top left of the layer at its own size, or
    /// scaled to fit within the size of the view given, in device pixels, with the sublayers above it, bottom to top,
    /// each group with the sublayers in it. Answers false where the layer could not show the frame.
    #[must_use]
    fn show_frame(&self, frame: Frame) -> bool;
    /// Places the frame on display again, as when the view that it is scaled into changes size.
    fn place_frame(&self, fit_within: Option<IntSize>);
    /// Stops showing the frame, so that the view shows what lies behind the layer until the next frame.
    fn show_nothing(&self);
    /// Lets go of content that the layer stopped showing once the window server can no longer be reading it, and
    /// answers how soon to ask again, where it still holds some.
    fn release_content_window_server_let_go_of(&self) -> Option<std::time::Duration> {
        None
    }
}

/// Gives back the memory of the surfaces that were let go of since the last call, where the system holds on to it
/// until it is asked.
pub fn give_back_memory_of_released_surfaces() {
    #[cfg(windows)]
    direct_composition::destroy_released_textures_of_d3d11_device();
}

/// The window server of a new presentation, or none where frames reach the screen only through the presentation.
pub fn create_for_presentation(raster: &RasterHost) -> Option<Rc<dyn WindowServer>> {
    #[cfg(target_os = "macos")]
    {
        let _ = raster;
        core_animation::CoreAnimationWindowServer::create()
    }
    #[cfg(windows)]
    {
        direct_composition::DirectCompositionWindowServer::create(raster)
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = raster;
        None
    }
}

/// Media that a remote layer is asked whether it can show as it is.
#[derive(Clone, Copy)]
pub enum MediaToShow<'a> {
    Surface(&'a Rc<PresentableSurface>),
    Video(&'a VideoFrameForWindowServer),
}

/// How the colors of a frame of a video are coded: its coding-independent code points, and the metadata of its high
/// dynamic range.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct VideoColorMetadata {
    pub color_primaries: u8,
    pub transfer_characteristics: u8,
    pub matrix_coefficients: u8,
    pub video_full_range_flag: u8,
    pub mastering_display_color_volume: Option<MasteringDisplayColorVolume>,
    pub content_light_level_information: Option<ContentLightLevelInformation>,
    // The brightest light in the frame's scene in cd/m².
    pub maximum_scene_luminance: Option<f32>,
}

// The code points of the transfer characteristics of PQ and HLG, which are of high dynamic range.
pub const TRANSFER_CHARACTERISTICS_SMPTE_ST_2084: u8 = 16;
pub const TRANSFER_CHARACTERISTICS_HLG: u8 = 18;

impl VideoColorMetadata {
    pub fn holds_high_dynamic_range(&self) -> bool {
        matches!(
            self.transfer_characteristics,
            TRANSFER_CHARACTERISTICS_SMPTE_ST_2084 | TRANSFER_CHARACTERISTICS_HLG
        )
    }
}

/// How the alpha of a frame of a video relates to its color, if the frame has any.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoFrameAlpha {
    Opaque,
    Premultiplied,
    Straight,
}

/// A frame of a video that the window server can show, which the decoder does not decode into again for as long as it
/// is held.
pub struct VideoFrameForWindowServer {
    frame: Arc<VideoFrame>,
    /// Tells the frame apart from every other frame of every video, unlike the `Rc` that a report of live content
    /// wraps it in anew.
    pub id: u64,
    surface: *mut c_void,
    pub visible_size: IntSize,
    pub color: VideoColorMetadata,
    pub alpha: VideoFrameAlpha,
}

impl VideoFrameForWindowServer {
    pub fn new(frame: Arc<VideoFrame>) -> Self {
        let color_metadata = frame.color_metadata();
        let cicp = color_metadata.cicp;
        let color = VideoColorMetadata {
            color_primaries: cicp.color_primaries() as u8,
            transfer_characteristics: cicp.transfer_characteristics() as u8,
            matrix_coefficients: cicp.matrix_coefficients() as u8,
            video_full_range_flag: cicp.video_full_range_flag() as u8,
            mastering_display_color_volume: color_metadata.mastering_display_color_volume.map(|volume| {
                MasteringDisplayColorVolume {
                    red: [volume.red.x, volume.red.y],
                    green: [volume.green.x, volume.green.y],
                    blue: [volume.blue.x, volume.blue.y],
                    white_point: [volume.white_point.x, volume.white_point.y],
                    maximum_luminance: volume.maximum_luminance,
                    minimum_luminance: volume.minimum_luminance,
                }
            }),
            content_light_level_information: color_metadata.content_light_level_information.map(|information| {
                ContentLightLevelInformation {
                    maximum_content_light_level: information.maximum_content_light_level,
                    maximum_frame_average_light_level: information.maximum_frame_average_light_level,
                }
            }),
            maximum_scene_luminance: color_metadata.maximum_scene_luminance,
        };
        let alpha = match frame.alpha_type() {
            None => VideoFrameAlpha::Opaque,
            Some(AlphaType::Premultiplied) => VideoFrameAlpha::Premultiplied,
            Some(AlphaType::Unpremultiplied) => VideoFrameAlpha::Straight,
        };
        Self {
            id: frame.id(),
            surface: surface_window_server_reads(&frame),
            visible_size: IntSize {
                width: i32::try_from(frame.width()).unwrap_or(i32::MAX),
                height: i32::try_from(frame.height()).unwrap_or(i32::MAX),
            },
            color,
            alpha,
            frame,
        }
    }

    /// The surface the frame is in where the window server can read it, an IOSurface on macOS, or null.
    pub fn surface(&self) -> *mut c_void {
        self.surface
    }
}

// Whether the frame is in a surface the window server can show as it is. The window server shows one surface, so it
// cannot show a frame whose alpha is in another.
pub fn frame_has_surface(frame: &VideoFrame) -> bool {
    frame.storage().surface().is_some() && frame.attached_alpha().is_none()
}

// The frame holds its surface, so the IOSurface lives as long as the frame.
#[cfg(target_os = "macos")]
fn surface_window_server_reads(frame: &VideoFrame) -> *mut c_void {
    match frame.storage().surface() {
        Some(surface) if frame_has_surface(frame) => surface.io_surface().core_foundation_pointer(),
        _ => std::ptr::null_mut(),
    }
}

#[cfg(not(target_os = "macos"))]
fn surface_window_server_reads(_: &VideoFrame) -> *mut c_void {
    std::ptr::null_mut()
}

impl std::fmt::Debug for VideoFrameForWindowServer {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("VideoFrameForWindowServer")
            .field("frame", &Arc::as_ptr(&self.frame))
            .field("surface", &self.surface)
            .field("visible_size", &self.visible_size)
            .finish()
    }
}

/// Where a frame shows when it is scaled to fit within the target, keeping its aspect ratio, in the target's middle.
pub fn rect_fitting_frame(frame_size: IntSize, target_size: IntSize) -> IntRect {
    let scale =
        (target_size.width as f32 / frame_size.width as f32).min(target_size.height as f32 / frame_size.height as f32);
    let width = ((frame_size.width as f32 * scale).round() as i32).max(1);
    let height = ((frame_size.height as f32 * scale).round() as i32).max(1);
    IntRect::new(
        target_size.width / 2 - width / 2,
        target_size.height / 2 - height / 2,
        width,
        height,
    )
}

/// Holds the sublayers that name it as their group, which the window server places, clips and fades together.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Group {
    /// From the pixels of the group to those of the group it is in, or to those of the frame.
    pub to_parent: AffineTransform,
    /// Clips the sublayers of the group to this rect of its own pixels, with its corners rounded by the radii.
    pub clip_rect: Option<FloatRect>,
    pub corner_radii: CornerRadii,
    /// Composites the sublayers of the group at this opacity, once they are composited with each other.
    pub opacity: f32,
}

impl Default for Group {
    fn default() -> Self {
        Self {
            to_parent: AffineTransform::identity(),
            clip_rect: None,
            corner_radii: CornerRadii::default(),
            opacity: 1.0,
        }
    }
}

/// What the window server shows below a sublayer, within `region` of the pixels of the group the sublayer is in, run
/// through the filters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Backdrop {
    pub region: FloatRect,
    pub filters: WindowServerBackdropFilters,
}

/// What a sublayer shows: a group of other sublayers, a tile of a painted layer or a fill, both at a rect of the pixels
/// of their group, a backdrop, or content placed and clipped as drawing it into the frame would place and clip it. A
/// sublayer holds its surfaces as `Surface` and its placed content as `Placed`.
#[derive(Clone, Debug, PartialEq)]
pub enum SublayerContent<Surface, Placed> {
    Group(Group),
    Tile {
        surface: Surface,
        rect: IntRect,
        /// What of the surface shows at `rect`. Around it, the surface of a tile holds a border of what lies beside the
        /// tile, which a filter blends the tile's edges with where the tile is shown scaled.
        rect_in_surface: IntRect,
        every_pixel_is_opaque: bool,
    },
    Color {
        color: Color,
        rect: IntRect,
    },
    Backdrop(Backdrop),
    Placed {
        content: Placed,
        placement: WindowServerPlacement,
    },
}

/// Content that the window server shows of a frame by itself. Geometry is in device pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct Sublayer<Surface, Placed> {
    /// Tells a sublayer apart from the others from one frame to the next, so that a frame changes only what moved.
    pub identity: u64,
    /// The index, among the sublayers of the frame, of the group the sublayer is in, which comes before it. Sublayers
    /// of one group, and those of the frame itself, which have none, are shown bottom to top.
    pub group_index: Option<usize>,
    pub content: SublayerContent<Surface, Placed>,
}

/// Placed content as a frame plans it: a canvas of the context by its id, a video by the handle of its sink, or a
/// surface.
#[derive(Clone, Debug, PartialEq)]
pub enum PlannedContent {
    Canvas(u64),
    Video(u64),
    Surface(Rc<PresentableSurface>),
}

/// A sublayer as a frame plans it, which tells whether a frame shows the same sublayers as the frame before.
pub type PlannedSublayer = Sublayer<Rc<PresentableSurface>, PlannedContent>;

/// Placed content of a frame on its way to the window server.
#[derive(Clone, Debug)]
pub enum PlacedContent {
    Surface(PresentableSurfaceLease),
    Video(Rc<VideoFrameForWindowServer>),
}

/// A sublayer of a frame on its way to the window server, which keeps the content of its surfaces as it is.
pub type FrameSublayer = Sublayer<PresentableSurfaceLease, PlacedContent>;

/// A frame that a remote layer shows.
pub struct Frame {
    /// Without a store, the store shown before stays, and only the sublayers change, unless the frame shows no store.
    pub store: Option<PresentableSurfaceLease>,
    /// Whether the sublayers are all of the frame, which then shows no store below them.
    pub shows_no_store: bool,
    pub painted_size: IntSize,
    pub device_pixel_ratio: f64,
    /// Where the frame is scaled to fit within the view, in device pixels, rather than shown at its own size.
    pub fit_within: Option<IntSize>,
    pub sublayers: Vec<FrameSublayer>,
}

/// The sublayers of a frame on its way to the window server, with the media of the planned ones as the live content of
/// the frame has them. A sublayer whose media is gone or outside of the viewport is left out, and so is every sublayer
/// of a group that is.
pub fn sublayers_for_frame(
    planned: &[PlannedSublayer],
    live_content: &LiveContent,
    presentable_surface_of_canvas: impl Fn(CanvasId) -> Option<Rc<PresentableSurface>>,
) -> Vec<FrameSublayer> {
    let mut sublayers = Vec::with_capacity(planned.len());
    let mut index_of_sublayer_for_frame: Vec<Option<usize>> = Vec::with_capacity(planned.len());
    for sublayer in planned {
        let group_index = match sublayer.group_index {
            None => None,
            // A group comes before the sublayers in it.
            Some(group_index) => match index_of_sublayer_for_frame.get(group_index).copied().flatten() {
                Some(index) => Some(index),
                None => {
                    index_of_sublayer_for_frame.push(None);
                    continue;
                }
            },
        };
        let content = match &sublayer.content {
            SublayerContent::Group(group) => Some(SublayerContent::Group(*group)),
            SublayerContent::Tile {
                surface,
                rect,
                rect_in_surface,
                every_pixel_is_opaque,
            } => Some(SublayerContent::Tile {
                surface: surface.lease(),
                rect: *rect,
                rect_in_surface: *rect_in_surface,
                every_pixel_is_opaque: *every_pixel_is_opaque,
            }),
            SublayerContent::Color { color, rect } => Some(SublayerContent::Color {
                color: *color,
                rect: *rect,
            }),
            SublayerContent::Backdrop(backdrop) => Some(SublayerContent::Backdrop(*backdrop)),
            SublayerContent::Placed { placement, .. } if placement.visible_content().is_empty() => None,
            SublayerContent::Placed { content, placement } => {
                let content = match content {
                    PlannedContent::Canvas(id) => presentable_surface_of_canvas(CanvasId(*id))
                        .map(|surface| PlacedContent::Surface(surface.lease())),
                    PlannedContent::Video(handle) => live_content
                        .video_sinks
                        .get(handle)
                        .filter(|sink| sink.frame_has_surface)
                        .and_then(|sink| sink.frame.clone())
                        .map(PlacedContent::Video),
                    PlannedContent::Surface(surface) => Some(PlacedContent::Surface(surface.lease())),
                };
                content.map(|content| SublayerContent::Placed {
                    content,
                    placement: placement.clone(),
                })
            }
        };
        let Some(content) = content else {
            index_of_sublayer_for_frame.push(None);
            continue;
        };
        index_of_sublayer_for_frame.push(Some(sublayers.len()));
        sublayers.push(FrameSublayer {
            identity: sublayer.identity,
            group_index,
            content,
        });
    }
    sublayers
}
