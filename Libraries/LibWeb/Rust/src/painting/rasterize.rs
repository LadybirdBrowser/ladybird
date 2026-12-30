/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Rasterizing an image into a bitmap of the host's, such as a cursor, an image bitmap or a notification icon: a display
//! list that draws the image, which the compositor rasterizes into the bitmap. A snapshot, such as a drag image, is a
//! raster that the compositor keeps instead.

use crate::compositor::connection::CompositorConnection;
use crate::layout::node_data::{NodeKind, NodeSlotId};
use crate::paint_stage::CompositorPoster;
use crate::painting::display_list::builder::RecordedDisplayList;
use crate::painting::display_list::chunks::{Chunk, chunks_of};
use crate::painting::display_list::commands::{
    Blend, CanvasId, ContextRef, DisplayListCommandRun, DisplayListResourceId, ImageFrameResourceId, SpatialNodeIndex,
    VISUAL_VIEWPORT_NODE_INDEX,
};
use crate::painting::display_list::ids::allocate_display_list_id;
use crate::painting::display_list_resources::DisplayListResources;
use crate::painting::drawn_image::DrawnImage;
use crate::painting::force_dark::ForceDarkRole;
use crate::painting::paint_read::{GeometryRead, PaintSource};
use crate::painting::vector_image_cache::{FfiVectorImageKey, VectorImageKey};
use crate::painting::vector_image_records::{VectorImageRecords, display_list_holding_vector_image_records};
use crate::painting::visual_context::{SpatialData, SpatialNodeTransforms, VisualContextTree, WorldTransforms};
use crate::render_state::DocumentHost;
use libcompositing_rust::display_list::raster_inside_context::{MAXIMUM_SNAPSHOT_LENGTH, RasterInsideContext};
use libcompositing_rust::font_description::FontDescription;
use libcompositing_rust::ipc_types::compositor_web_content_server::messages::{
    CreateSnapshot, RasterizeDisplayList, RasterizeDisplayListWithoutReply,
};
use libcompositing_rust::ipc_types::{Compositing_DisplayListProperties, Gfx_ShareableBitmap, SharedBitmap};
use libcore_rust::anonymous_buffer::{AnonymousBuffer, RawSharedMemoryHandle};
use libgfx_rust::font::FontHandle;
use libgfx_rust::image_frame::ImageFrameHandle;
use libgfx_rust::{FloatPoint, FloatRect, IntSize, ScalingMode, enclosing_int_rect};
use std::ffi::c_void;
use std::sync::Arc;

/// What an image is rasterized as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
#[expect(dead_code, reason = "C++ constructs the variants")]
pub enum FfiImageRasterizationKind {
    DecodedFrame,
    VectorImage,
    Gradient,
    Canvas,
}

/// An image to rasterize, and where in the bitmap it goes.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct FfiImageRasterization {
    pub kind: FfiImageRasterizationKind,
    pub device_pixels_per_css_pixel: f64,
    pub dest_rect: FloatRect,
    /// The `Gfx::DecodedImageFrame` a decoded frame draws.
    pub image_frame: *const c_void,
    pub scaling_mode: ScalingMode,
    /// The host of the document of the SVG image an SVG image draws, which keeps its rendering for `vector_image_key`.
    pub vector_image_host: *const DocumentHost,
    pub vector_image_key: FfiVectorImageKey,
    pub vector_image_size: IntSize,
    pub gradient_style_value: *const c_void,
    pub gradient_tile_size: crate::layout::used_values::FfiCssPixelSize,
    /// The `FfiColorResolutionStyle` the gradient's color stops resolve against.
    pub gradient_stop_color_resolution_style: *const c_void,
    /// The canvas a canvas draws, or 0 for a canvas that draws nothing.
    pub canvas_id: u64,
}

/// The display list that draws `image`, and what it draws besides its tape.
///
/// # Safety
///
/// What `image` points at must be live for the call.
unsafe fn record_image(image: &FfiImageRasterization) -> (RecordedDisplayList, DisplayListResources) {
    use crate::painting::display_list::device_pixels::DevicePixelConverter;
    use crate::painting::display_list::recorder::DisplayListRecorder;
    use crate::painting::record::paint::gradient_resolution::{
        record_resolved_gradient_fill, resolve_gradient_paint_with_input,
    };
    // Force-dark never reaches here: an image is darkened by classifying the image itself — not by inverting the fills
    // that raster it.
    let mut recorder = DisplayListRecorder::new(None);
    let mut resources = DisplayListResources::default();
    let dest_rect = image.dest_rect;
    match image.kind {
        FfiImageRasterizationKind::DecodedFrame => {
            // SAFETY: The caller keeps the frame live for the call.
            let frame = unsafe { ImageFrameHandle::retain(image.image_frame) };
            recorder.draw_scaled_decoded_image_frame(
                dest_rect,
                None,
                ImageFrameResourceId(frame.id()),
                image.scaling_mode,
                Blend::NORMAL,
                ForceDarkRole::None,
            );
            resources.images.insert(frame.id(), DrawnImage::Frame(frame));
        }
        FfiImageRasterizationKind::VectorImage => {
            // SAFETY: The caller keeps the host live for the call.
            let vector_image = unsafe { image.vector_image_host.as_ref() }
                .and_then(|host| host.vector_image(&VectorImageKey::of(&image.vector_image_key)))
                .unwrap_or_else(VectorImageRecords::empty);
            recorder.paint_vector_image_records(
                DisplayListResourceId(vector_image.id()),
                dest_rect,
                image.vector_image_size,
            );
            resources.vector_images.insert(vector_image.id(), vector_image);
        }
        FfiImageRasterizationKind::Gradient => {
            // SAFETY: The caller keeps the gradient style value and the style its color stops resolve against live for
            // the call.
            let (gradient_style_value, color_input) = unsafe {
                (
                    &*image
                        .gradient_style_value
                        .cast::<crate::css::style_value::StyleValueData>(),
                    crate::css::computed_color::for_ffi_style(image.gradient_stop_color_resolution_style.cast()),
                )
            };
            let resolved =
                resolve_gradient_paint_with_input(gradient_style_value, image.gradient_tile_size.into(), &color_input);
            record_resolved_gradient_fill(
                &mut recorder,
                DevicePixelConverter::new(image.device_pixels_per_css_pixel),
                &resolved,
                dest_rect,
                Blend::NORMAL,
                ForceDarkRole::None,
            );
        }
        FfiImageRasterizationKind::Canvas => {
            if image.canvas_id != 0 {
                recorder.draw_canvas(
                    enclosing_int_rect(dest_rect),
                    CanvasId(image.canvas_id),
                    image.scaling_mode,
                );
            }
        }
    }
    (recorder.into_builder().finish(), resources)
}

/// A shareable `Gfx::Bitmap` of the host's, which it lends for a call.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FfiTargetBitmap {
    pub pixels: RawSharedMemoryHandle,
    pub size: IntSize,
    /// A `Gfx::BitmapFormat`.
    pub format: u32,
    /// A `Gfx::AlphaType`.
    pub alpha_type: u32,
}

impl FfiTargetBitmap {
    /// The bitmap as a message carries it, or none where its memory cannot be shared.
    ///
    /// # Safety
    ///
    /// The host must keep the bitmap.
    unsafe fn share(self) -> Gfx_ShareableBitmap {
        // SAFETY: Guaranteed by the caller.
        let pixels = unsafe { AnonymousBuffer::share_lent(self.pixels, 0) };
        Some(SharedBitmap {
            pixels: pixels.shared_memory?.1.into(),
            size: self.size,
            format: self.format,
            alpha_type: self.alpha_type,
        })
    }
}

/// What the compositor rasterizes a display list into.
pub(crate) enum RasterTarget {
    /// A bitmap of the host's, which the call waits for the compositor to rasterize into.
    Bitmap(Gfx_ShareableBitmap),
    /// A bitmap of the host's, which holds the raster for what is sent to the compositor after it. The host does not
    /// read it.
    BitmapForCompositor(Gfx_ShareableBitmap),
    /// A snapshot of the size that the compositor keeps under the token, of only what the list draws inside the
    /// context, if one is given.
    Snapshot(u64, IntSize, Option<RasterInsideContext>),
}

/// Has the compositor rasterize the display list into `target`, against `tree`, the visual context tree it was recorded
/// against.
#[allow(clippy::too_many_arguments)]
pub(crate) fn rasterize(
    connection: &CompositorConnection,
    display_list: &RecordedDisplayList,
    tree: Arc<VisualContextTree>,
    scroll_offsets: Vec<FloatPoint>,
    root_group_color: libgfx_rust::Color,
    resources: &DisplayListResources,
    target: RasterTarget,
) -> bool {
    let Some(poster) = connection.poster().map(CompositorPoster::new) else {
        return false;
    };
    let display_list = display_list_holding_vector_image_records(display_list, &resources.vector_images);
    let resources = resources.with_vector_image_resources();
    let fonts: Vec<FontHandle> = resources.fonts.values().cloned().collect();
    let images: Vec<DrawnImage> = resources.images.values().cloned().collect();
    // The list goes whole, as chunks named by what the compositor replays.
    let chunks: Vec<Chunk> = chunks_of(&display_list.bytes, &display_list.command_runs, &display_list.chunks)
        .map(|(chunk, records, runs)| {
            let chunk_start = chunk.byte_end - records.len() as u32;
            let runs = runs
                .iter()
                .map(|run| DisplayListCommandRun {
                    offset: run.offset - chunk_start,
                    ..*run
                })
                .collect();
            Chunk::named(records.to_vec(), runs)
        })
        .collect();
    let chunks: Vec<&Chunk> = chunks.iter().collect();
    let properties = Compositing_DisplayListProperties {
        id: allocate_display_list_id(),
        compatible_visual_context_tree_structural_epoch: tree.structural_epoch,
        surface_clear_color: None,
        root_group_color,
        window: None,
    };
    let chunks_in_paint_order = chunks.iter().map(|chunk| chunk.id).collect();
    let Some(display_list) = poster.share_display_list(chunks_in_paint_order, &chunks, properties, None) else {
        ak::warnln!(
            "WebContent: Could not place a {} byte display list to rasterize in shared memory",
            display_list.bytes.len()
        );
        return false;
    };
    // The fonts and the images stay registered while they are held here.
    if !poster.register_fonts_and_images(&fonts, &images) {
        return false;
    }
    let described_fonts = fonts.iter().map(FontDescription::of).collect();
    match target {
        RasterTarget::Bitmap(target_bitmap) => connection
            .request(RasterizeDisplayList {
                target_bitmap,
                fonts: described_fonts,
                display_list,
                visual_context_tree: tree,
                scroll_offsets,
            })
            .is_some_and(|response| response.success),
        RasterTarget::BitmapForCompositor(target_bitmap) => {
            connection.post_or_lose_compositor(RasterizeDisplayListWithoutReply {
                target_bitmap,
                fonts: described_fonts,
                display_list,
                visual_context_tree: tree,
                scroll_offsets,
            })
        }
        RasterTarget::Snapshot(token, size, inside_context) => connection.post_or_lose_compositor(CreateSnapshot {
            token,
            size,
            fonts: described_fonts,
            display_list,
            visual_context_tree: tree,
            scroll_offsets,
            inside_context,
        }),
    }
}

/// Has the compositor rasterize the display list into a new bitmap of `size`, as [`rasterize`] does. The frame over it
/// holds the raster for what is sent to the compositor after it.
pub(crate) fn rasterize_into_image_frame(
    connection: &CompositorConnection,
    display_list: &RecordedDisplayList,
    tree: Arc<VisualContextTree>,
    scroll_offsets: Vec<FloatPoint>,
    root_group_color: libgfx_rust::Color,
    resources: &DisplayListResources,
    size: IntSize,
) -> Option<ImageFrameHandle> {
    use libimagedecoderclient_rust::frame::{DecodedImageFrame, FrameMemory, FramePixels};
    use libimagedecoderclient_rust::image::{AlphaType, BitmapFormat, ColorSpace};

    if size.width > MAXIMUM_SNAPSHOT_LENGTH || size.height > MAXIMUM_SNAPSHOT_LENGTH {
        return None;
    }
    let size_in_bytes = usize::try_from(size.width).ok()? * usize::try_from(size.height).ok()? * 4;
    let pixels = AnonymousBuffer::create(size_in_bytes).ok()?;
    let target = SharedBitmap {
        pixels: pixels.share().shared_memory?.1.into(),
        size,
        format: BitmapFormat::BGRA8888 as u32,
        alpha_type: AlphaType::Premultiplied as u32,
    };
    let frame = ImageFrameHandle::receive(DecodedImageFrame {
        pixels: FramePixels {
            memory: FrameMemory::SharedMemory {
                file: Arc::new(pixels.shared_memory?.1.into()),
                offset_of_pixels: 0,
            },
            size: libimagedecoderclient_rust::image::IntSize {
                width: size.width,
                height: size.height,
            },
            format: BitmapFormat::BGRA8888 as u32,
            alpha_type: AlphaType::Premultiplied as u32,
            color_space: ColorSpace::Srgb,
        },
        gain_map: None,
    })?;
    rasterize(
        connection,
        display_list,
        tree,
        scroll_offsets,
        root_group_color,
        resources,
        RasterTarget::BitmapForCompositor(Some(target)),
    )
    .then_some(frame)
}

/// Has the compositor rasterize `image` into `target_bitmap`, and waits for it to.
///
/// # Safety
///
/// What `image` points at and `target_bitmap` must be live for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn render_state_rasterize_image(
    connection: &CompositorConnection,
    image: &FfiImageRasterization,
    target_bitmap: FfiTargetBitmap,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let ((display_list, resources), target_bitmap) = unsafe { (record_image(image), target_bitmap.share()) };
    rasterize(
        connection,
        &display_list,
        Arc::new(VisualContextTree::create_identity()),
        Vec::new(),
        libgfx_rust::Color::TRANSPARENT,
        &resources,
        RasterTarget::Bitmap(target_bitmap),
    )
}

/// Has the compositor keep a snapshot of the size, at most 8192 pixels on a side, that `image` fills. Answers the token
/// that names it, or 0 if there is none.
///
/// # Safety
///
/// What `image` points at must be live for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn render_state_snapshot_image(
    connection: &CompositorConnection,
    image: &FfiImageRasterization,
    size: IntSize,
) -> u64 {
    let scale = 1f64.min(f64::from(MAXIMUM_SNAPSHOT_LENGTH) / f64::from(size.width.max(size.height)));
    let scaled = |length: i32| ((f64::from(length) * scale) as i32).max(1);
    let size = IntSize {
        width: scaled(size.width),
        height: scaled(size.height),
    };
    let image = FfiImageRasterization {
        dest_rect: FloatRect::new(0.0, 0.0, size.width as f32, size.height as f32),
        ..*image
    };
    let token = connection.next_snapshot_token();
    // SAFETY: Guaranteed by the caller.
    let (display_list, resources) = unsafe { record_image(&image) };
    let is_rasterized = rasterize(
        connection,
        &display_list,
        Arc::new(VisualContextTree::create_identity()),
        Vec::new(),
        libgfx_rust::Color::TRANSPARENT,
        &resources,
        RasterTarget::Snapshot(token, size, None),
    );
    if is_rasterized { token } else { 0 }
}

/// Has the compositor rasterize the recording the document of `host` took in last into `target_bitmap`,
/// the size of the document's viewport. The bitmap holds the raster for what is sent to the
/// compositor after this.
///
/// # Safety
///
/// `host` must be a live document host, on its document's thread, and `target_bitmap` must be live for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn render_state_rasterize_last_recording(
    connection: &CompositorConnection,
    host: &DocumentHost,
    read: &crate::render_state::BegunRead,
    target_bitmap: FfiTargetBitmap,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let target_bitmap = unsafe { target_bitmap.share() };
    let recording =
        crate::painting::ffi::read_arena(host, read, (), |arena, ()| arena.paint_state().last_recording.clone());
    let Some((recording, tree)) = recording.and_then(|recording| {
        let tree = recording.visual_context_tree.clone()?;
        Some((recording, tree))
    }) else {
        return false;
    };
    rasterize(
        connection,
        &recording.display_list(),
        tree,
        Vec::new(),
        recording.root_group_color,
        &recording.resources,
        RasterTarget::BitmapForCompositor(target_bitmap),
    )
}

/// The outermost SVG root that contains `subtree`, or else `subtree`.
fn isolation_root(source: &PaintSource<'_>, subtree: NodeSlotId) -> NodeSlotId {
    std::iter::successors(source.node_parent_if_live(subtree), |&node| {
        source.node_parent_if_live(node)
    })
    .filter(|&node| source.node_kind_if_live(node) == Some(NodeKind::SVGSVGBox))
    .last()
    .unwrap_or(subtree)
}

/// The context that `subtree` is drawn inside, around the nodes it adds for itself, in the space that the outermost SVG
/// root containing it is drawn inside, so that the SVG transforms around it stay.
pub(crate) fn context_around_subtree(
    source: &PaintSource<'_>,
    tree: &VisualContextTree,
    subtree: NodeSlotId,
) -> ContextRef {
    let root = isolation_root(source, subtree);
    let nodes_of_root = source.frame().rows.visual_context_node_handles(root);
    let draws_in_space_of_parent = |spatial: SpatialNodeIndex| {
        matches!(
            tree.spatial_nodes[spatial.0 as usize].data,
            SpatialData::BackfaceVisibility(_)
        )
    };
    let mut spatial = source.paintable_data(root).accumulated_visual_context.spatial;
    while spatial != VISUAL_VIEWPORT_NODE_INDEX
        && (nodes_of_root.spatial.contains(&spatial) || draws_in_space_of_parent(spatial))
    {
        spatial = tree.spatial_nodes[spatial.0 as usize].parent;
    }
    let context = source.paintable_data(subtree).accumulated_visual_context;
    let own_nodes = source.frame().rows.visual_context_node_handles(subtree);
    let mut clip = context.clip;
    while !clip.is_none() && own_nodes.clip_handles().any(|own| own == clip) {
        clip = tree.clip_nodes[clip.0 as usize].parent;
    }
    let mut effect = context.effect;
    while !effect.is_none() && own_nodes.effects.contains(&effect) {
        effect = tree.effect_nodes[effect.0 as usize].parent;
    }
    ContextRef { spatial, clip, effect }
}

pub(crate) fn point_in_space_of_viewport_point(
    tree: &VisualContextTree,
    scroll_offsets: &[FloatPoint],
    space: SpatialNodeIndex,
    point: FloatPoint,
) -> Option<FloatPoint> {
    WorldTransforms::new(tree, scroll_offsets, None)
        .bounds_in_space_of_root_rect(space, FloatRect::new(point.x, point.y, 0.0, 0.0))
        .map(FloatRect::top_left)
}
