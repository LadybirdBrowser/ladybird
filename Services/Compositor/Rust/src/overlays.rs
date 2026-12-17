/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the compositor draws over the page of a context: the overlays the browser asks for. They are recorded as display
//! list records and played through the same painter as the page.

use crate::host::WebContentClientId;
use crate::surfaces::painting_surface::PaintingSurface;
use ak::time::MonotonicTime;
use libcompositing_rust::display_list::builder::{DisplayListBuilder, HEADER_SIZE, PendingInlineClip};
use libcompositing_rust::display_list::commands::CompositorContextId;
use libcompositing_rust::display_list::commands::{
    ContextRef, DisplayListCommand, DisplayListDataSpan, DisplayListGlyph, DisplayListPaintStyle, DrawGlyphRun,
    FillPath, FillRect, FontResourceId, OptionalFloatRect, PathPaintKind, ReplayLayer, StrokePath,
};
use libcompositing_rust::display_list::ffi_bytes::FfiBytes;
use libcompositing_rust::display_list::replay::{
    RecordsContext, ReplayCanvas, ReplayFrame, ReplayPainter, replay_records,
};
use libcompositing_rust::host::SurfaceDraw;
pub use libcompositing_rust::ipc_types::{
    Compositing_CompositorLayersOverlayState as CompositorLayersOverlayState,
    Compositing_PausedDebuggerOverlayAction as PausedDebuggerOverlayAction,
    Compositing_PausedDebuggerOverlayState as PausedDebuggerOverlayState,
    Compositing_PictureInPictureControl as PictureInPictureControl,
    Compositing_PictureInPictureControlsState as PictureInPictureControlsState, Compositing_UIOverlays as UIOverlays,
};
use libcompositing_rust::overlays::{
    PausedDebuggerOverlayGeometry, paused_debugger_overlay_geometry, picture_in_picture_controls_geometry,
    scaled_overlay_length,
};
use libcompositing_rust::scrolling::overlay_fade::OverlayFade;
use libcompositing_rust::visual_context::{TransformData, TransformDataRole, VisualContextTree};
use libgfx_rust::path::Path;
use libgfx_rust::{
    CapStyle, Color, CompositingAndBlendingOperator, FloatMatrix4x4, FloatPoint, FloatRect, FloatSize,
    GlyphRunOrientation, IntRect, IntSize, JoinStyle, ShouldAntiAlias, WindingRule, enclosing_int_rect,
};
use libipc_rust::wire::Utf8String;
use std::borrow::Cow;
use std::rc::Rc;

/// A label of an overlay as the host shapes it: the font it resolved, in the overlays' resources, and where each glyph
/// goes along the line, in device pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct OverlayLabel {
    pub font_id: u64,
    pub glyph_ids: Vec<u32>,
    pub glyph_x_positions: Vec<f32>,
    pub width: f32,
    /// Of the font at the size the label is shaped at: the ascent above the baseline, which is negative, and the
    /// descent.
    pub ascent: f32,
    pub descent: f32,
    /// The ascent the painter places glyphs below, at the font's own size.
    pub font_ascent: f32,
}

/// Shapes the label of an overlay, in the font family given or the default one, at a font size and a device pixel
/// ratio.
pub trait OverlayLabelShaper {
    fn shape_overlay_label(
        &self,
        font_family: Option<&str>,
        font_size_in_points: f32,
        device_pixel_ratio: f64,
        text: &str,
    ) -> Option<OverlayLabel>;
}

const PAUSED_DEBUGGER_LABEL: &str = "Paused in debugger";
const PAUSED_DEBUGGER_LABEL_FONT_SIZE_IN_POINTS: f32 = 12.0;

const DRAG_IMAGE_OPACITY: f32 = 0.75;

/// The image of a drag that started in `source_context`, which is this context or one nested in it: a snapshot that the
/// client keeps, with its hot spot under the pointer. The size, the hot spot and the pointer are in device pixels of
/// this context.
#[derive(Clone)]
pub struct DragImage {
    pub client: WebContentClientId,
    pub source_context: CompositorContextId,
    pub snapshot: Rc<PaintingSurface>,
    pub size: FloatSize,
    pub hot_spot: FloatPoint,
    /// None until the pointer is known.
    pub pointer: Option<FloatPoint>,
    /// The latest input event that the client showed the image for.
    pub input_event_id: u64,
}

impl DragImage {
    pub fn rect(&self) -> Option<FloatRect> {
        let pointer = self.pointer?;
        Some(FloatRect::new(
            pointer.x - self.hot_spot.x,
            pointer.y - self.hot_spot.y,
            self.size.width,
            self.size.height,
        ))
    }

    fn picture(&self) -> Option<DragImagePicture> {
        Some(DragImagePicture {
            snapshot: self.snapshot.clone(),
            rect: enclosing_int_rect(self.rect()?),
        })
    }
}

#[derive(Default)]
pub struct ContextOverlays {
    ui_overlays: UIOverlays,
    picture_in_picture_controls_fade: OverlayFade,
    // The label of the paused debugger overlay, for the font family and device pixel ratio it was shaped for.
    paused_debugger_label: Option<(Option<Utf8String>, f64, Option<OverlayLabel>)>,
    compositor_layers_overlay_needs_frames_until: Option<MonotonicTime>,
    drag_image: Option<DragImage>,
}

impl ContextOverlays {
    pub fn ui_overlays(&self) -> &UIOverlays {
        &self.ui_overlays
    }

    /// Answers whether the overlays changed. A frame finds what that repaints by comparing what the overlays draw over
    /// it with what they drew over the frame before.
    pub fn set_ui_overlays(&mut self, ui_overlays: UIOverlays, now: MonotonicTime) -> bool {
        if self.ui_overlays == ui_overlays {
            return false;
        }
        self.ui_overlays = ui_overlays;
        let shows_picture_in_picture_controls = self
            .ui_overlays
            .picture_in_picture_controls
            .is_some_and(|controls| controls.shown);
        self.picture_in_picture_controls_fade
            .fade_to(if shows_picture_in_picture_controls { 1.0 } else { 0.0 }, now);
        true
    }

    pub fn set_compositor_layers_overlay_needs_frames_until(&mut self, until: Option<MonotonicTime>) {
        self.compositor_layers_overlay_needs_frames_until = until;
    }

    pub fn drag_image(&self) -> Option<&DragImage> {
        self.drag_image.as_ref()
    }

    /// Answers whether what the drag image draws changed.
    pub fn set_drag_image(&mut self, drag_image: Option<DragImage>) -> bool {
        let picture_of = |drag_image: Option<&DragImage>| drag_image.and_then(DragImage::picture);
        let changed = picture_of(self.drag_image.as_ref()) != picture_of(drag_image.as_ref());
        self.drag_image = drag_image;
        changed
    }

    pub fn fades_or_compositor_layers_overlay_need_frame(&self) -> bool {
        self.picture_in_picture_controls_fade.is_fading() || self.compositor_layers_overlay_needs_frames_until.is_some()
    }

    /// Answers whether the compositor layers overlay needs a frame: until one is presented at the end of the time it
    /// needs them for, which no longer shows a highlight.
    pub fn compositor_layers_overlay_needs_frame(&mut self, frame_time: MonotonicTime) -> bool {
        let Some(until) = self.compositor_layers_overlay_needs_frames_until else {
            return false;
        };
        if frame_time >= until {
            self.compositor_layers_overlay_needs_frames_until = None;
        }
        true
    }

    /// Advances the fades to a frame, answering whether any of them changed.
    pub fn advance_fades(&mut self, frame_time: MonotonicTime) -> bool {
        self.picture_in_picture_controls_fade.advance_to(frame_time)
    }

    /// What the overlays draw over a frame of the page.
    pub fn picture_of_frame(
        &mut self,
        viewport_size: IntSize,
        device_pixel_ratio: f64,
        label_shaper: &dyn OverlayLabelShaper,
    ) -> OverlayPicture {
        let viewport_rect = IntRect::new(0, 0, viewport_size.width, viewport_size.height);
        let mut bounds = IntRect::default();

        let mut ui_overlay_records = DisplayListBuilder::new();
        if let Some(paused_debugger) = self.ui_overlays.paused_debugger.clone() {
            let label = self.paused_debugger_label(&paused_debugger, device_pixel_ratio, label_shaper);
            record_paused_debugger_overlay(
                &mut ui_overlay_records,
                viewport_size,
                device_pixel_ratio,
                &paused_debugger,
                label,
            );
        }

        let mut picture_in_picture_controls = None;
        let opacity = self.picture_in_picture_controls_fade.opacity();
        if let Some(controls) = &self.ui_overlays.picture_in_picture_controls
            && opacity > 0.0
        {
            let mut records = DisplayListBuilder::new();
            let controls_bounds =
                record_picture_in_picture_controls(&mut records, viewport_size, device_pixel_ratio, controls);
            picture_in_picture_controls = Some(PictureInPictureControlsPicture {
                opacity,
                bounds: controls_bounds,
                records: AlignedRecords::new(&records.finish().bytes),
            });
        }

        if self.ui_overlays.paused_debugger.is_some() || picture_in_picture_controls.is_some() {
            bounds = viewport_rect;
        }
        let drag_image = self.drag_image.as_ref().and_then(DragImage::picture);
        if let Some(drag_image) = &drag_image {
            bounds = bounds.united(drag_image.rect);
        }
        OverlayPicture {
            ui_overlay_records: AlignedRecords::new(&ui_overlay_records.finish().bytes),
            picture_in_picture_controls,
            drag_image,
            bounds: bounds.intersected(viewport_rect),
            compositor_layers: self.ui_overlays.compositor_layers.clone(),
        }
    }

    fn paused_debugger_label(
        &mut self,
        paused_debugger: &PausedDebuggerOverlayState,
        device_pixel_ratio: f64,
        label_shaper: &dyn OverlayLabelShaper,
    ) -> Option<&OverlayLabel> {
        let is_cached = self
            .paused_debugger_label
            .as_ref()
            .is_some_and(|(font_family, ratio, _)| {
                *font_family == paused_debugger.font_family && *ratio == device_pixel_ratio
            });
        if !is_cached {
            let label = label_shaper.shape_overlay_label(
                font_family_name(paused_debugger.font_family.as_ref()).as_deref(),
                PAUSED_DEBUGGER_LABEL_FONT_SIZE_IN_POINTS,
                device_pixel_ratio,
                PAUSED_DEBUGGER_LABEL,
            );
            self.paused_debugger_label = Some((paused_debugger.font_family.clone(), device_pixel_ratio, label));
        }
        self.paused_debugger_label
            .as_ref()
            .and_then(|(_, _, label)| label.as_ref())
    }
}

pub(crate) fn font_family_name(font_family: Option<&Utf8String>) -> Option<Cow<'_, str>> {
    font_family.map(|font_family| String::from_utf8_lossy(font_family.as_bytes()))
}

// Records in memory aligned for every command and payload object they hold, which the painter checks and a Vec<u8>
// does not promise.
struct AlignedRecords {
    words: Vec<u64>,
    size: usize,
}

impl AlignedRecords {
    fn new(bytes: &[u8]) -> Self {
        let mut words = vec![0u64; bytes.len().div_ceil(8)];
        for (word, chunk) in words.iter_mut().zip(bytes.chunks(8)) {
            let mut word_bytes = [0u8; 8];
            word_bytes[..chunk.len()].copy_from_slice(chunk);
            *word = u64::from_ne_bytes(word_bytes);
        }
        Self {
            words,
            size: bytes.len(),
        }
    }

    fn as_bytes(&self) -> &[u8] {
        // SAFETY: The words hold `size` initialized bytes.
        unsafe { ak::slice_from_raw_parts(self.words.as_ptr().cast(), self.size) }
    }
}

struct PictureInPictureControlsPicture {
    opacity: f32,
    bounds: IntRect,
    records: AlignedRecords,
}

struct DragImagePicture {
    snapshot: Rc<PaintingSurface>,
    rect: IntRect,
}

impl PartialEq for DragImagePicture {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.snapshot, &other.snapshot) && self.rect == other.rect
    }
}

/// What the overlays draw over one frame, in the order they are drawn, and the part of the viewport they cover.
pub struct OverlayPicture {
    ui_overlay_records: AlignedRecords,
    picture_in_picture_controls: Option<PictureInPictureControlsPicture>,
    drag_image: Option<DragImagePicture>,
    pub bounds: IntRect,
    /// The compositor records that overlay once it has rastered the frame's tiles, which it shows.
    pub compositor_layers: Option<CompositorLayersOverlayState>,
}

thread_local! {
    // The overlays are recorded in the space of the viewport, which no node of a tree transforms.
    static OVERLAY_TREE: VisualContextTree = VisualContextTree::create(TransformData {
        matrix: FloatMatrix4x4::identity(),
        origin: FloatPoint::default(),
        sorting_context_root_index: None,
        flattens_inherited_transform: false,
        role: TransformDataRole::CssTransform,
        synthetic_plane: false,
        establishes_sorting_context: false,
        bounds: FloatRect::default(),
    });
}

/// Records drawn over a frame in the space of the viewport, as the overlays of the browser are.
pub struct OverlayRecords(AlignedRecords);

impl OverlayRecords {
    pub(crate) fn record(record: impl FnOnce(&mut OverlayRecorder<'_>)) -> Self {
        let mut builder = DisplayListBuilder::new();
        record(&mut OverlayRecorder {
            builder: &mut builder,
            clip_of_appended_commands: None,
        });
        Self(AlignedRecords::new(&builder.finish().bytes))
    }

    pub fn paint(&self, canvas: &mut ReplayCanvas<'_, impl ReplayPainter>) {
        replay_overlay_records(&self.0, canvas);
    }
}

fn replay_overlay_records(records: &AlignedRecords, canvas: &mut ReplayCanvas<'_, impl ReplayPainter>) {
    OVERLAY_TREE.with(|tree| {
        let frame = ReplayFrame::unscrolled(0);
        let context = RecordsContext {
            tree,
            frame: &frame,
            scrollbar_part: None,
        };
        replay_records(records.as_bytes(), &context, canvas);
    });
}

impl OverlayPicture {
    /// Whether the overlays draw over a frame what `other` draws over its frame, but for the overlay of the compositor's
    /// layers.
    pub fn draws_same_as(&self, other: &OverlayPicture) -> bool {
        self.bounds == other.bounds
            && self.ui_overlay_records_draw_same_as(other)
            && self.picture_in_picture_controls_draw_same_as(other)
            && self.drag_image == other.drag_image
    }

    /// What of the viewport the overlays draw otherwise than over the frame `latest`, but for the overlay of the
    /// compositor's layers.
    pub fn damage_since(&self, latest: &OverlayPicture) -> IntRect {
        if !self.ui_overlay_records_draw_same_as(latest) {
            return self.bounds.united(latest.bounds);
        }
        let rect_of_drag_image = |picture: &OverlayPicture| {
            picture
                .drag_image
                .as_ref()
                .map_or_else(IntRect::default, |image| image.rect)
        };
        let damage_of_drag_image = if self.drag_image == latest.drag_image {
            IntRect::default()
        } else {
            rect_of_drag_image(self).united(rect_of_drag_image(latest))
        };
        if self.picture_in_picture_controls_draw_same_as(latest) {
            return damage_of_drag_image;
        }
        let bounds_of_picture_in_picture_controls = |picture: &OverlayPicture| {
            picture
                .picture_in_picture_controls
                .as_ref()
                .map_or_else(IntRect::default, |controls| controls.bounds)
        };
        bounds_of_picture_in_picture_controls(self)
            .united(bounds_of_picture_in_picture_controls(latest))
            .united(damage_of_drag_image)
    }

    fn ui_overlay_records_draw_same_as(&self, other: &OverlayPicture) -> bool {
        self.ui_overlay_records.as_bytes() == other.ui_overlay_records.as_bytes()
    }

    fn picture_in_picture_controls_draw_same_as(&self, other: &OverlayPicture) -> bool {
        match (&self.picture_in_picture_controls, &other.picture_in_picture_controls) {
            (Some(controls), Some(other_controls)) => {
                controls.opacity == other_controls.opacity
                    && controls.bounds == other_controls.bounds
                    && controls.records.as_bytes() == other_controls.records.as_bytes()
            }
            (None, None) => true,
            _ => false,
        }
    }

    /// Paints the overlays over a frame.
    pub fn paint(&self, canvas: &mut ReplayCanvas<'_, impl ReplayPainter>) {
        replay_overlay_records(&self.ui_overlay_records, canvas);
        if let Some(controls) = &self.picture_in_picture_controls {
            with_opacity(canvas, controls.opacity, controls.bounds, |canvas| {
                replay_overlay_records(&controls.records, canvas);
            });
        }
        if let Some(drag_image) = &self.drag_image {
            with_opacity(canvas, DRAG_IMAGE_OPACITY, drag_image.rect, |canvas| {
                let size = drag_image.snapshot.size();
                canvas.painter.draw_surface(&SurfaceDraw {
                    surface: Rc::as_ptr(&drag_image.snapshot).cast_mut().cast(),
                    source_rect: IntRect::new(0, 0, size.width, size.height),
                    target_rect: drag_image.rect,
                    filtered: true,
                });
            });
        }
    }
}

fn with_opacity<Painter: ReplayPainter>(
    canvas: &mut ReplayCanvas<'_, Painter>,
    opacity: f32,
    bounds: IntRect,
    paint: impl FnOnce(&mut ReplayCanvas<'_, Painter>),
) {
    canvas.push_layer(&ReplayLayer {
        opacity,
        content_bounds: OptionalFloatRect::from(Some(bounds.to_float())),
        ..Default::default()
    });
    paint(canvas);
    canvas.pop();
}

/// The records of one overlay, with the payload of each command laid out after the command as the painter reads it.
pub(crate) struct OverlayRecorder<'a> {
    builder: &'a mut DisplayListBuilder,
    clip_of_appended_commands: Option<IntRect>,
}

impl OverlayRecorder<'_> {
    fn append<C: DisplayListCommand>(&mut self, command: &C, inline_data: &[u8]) {
        match self.clip_of_appended_commands {
            Some(clip) => self.builder.append_with_inline_clips(
                command,
                inline_data,
                ContextRef::default(),
                &[PendingInlineClip::intersecting_device_rect(clip)],
            ),
            None => self.builder.append(command, inline_data, ContextRef::default()),
        }
    }

    /// Clips what `record` appends to `clip`.
    pub(crate) fn clipped_to(&mut self, clip: IntRect, record: impl FnOnce(&mut Self)) {
        let outer_clip = self.clip_of_appended_commands;
        self.clip_of_appended_commands = Some(outer_clip.map_or(clip, |outer_clip| outer_clip.intersected(clip)));
        record(self);
        self.clip_of_appended_commands = outer_clip;
    }

    // The span of `data` placed after a command of type `C`, at an offset aligned for the data, with the padding
    // that takes put in front of it.
    fn data_after_command<C: DisplayListCommand>(
        &self,
        data: &[u8],
        alignment: usize,
    ) -> (DisplayListDataSpan, Vec<u8>) {
        let payload_start = self.builder.byte_size() + HEADER_SIZE;
        let command_end = payload_start + std::mem::size_of::<C>();
        let padding = command_end.next_multiple_of(alignment) - command_end;
        let mut inline_data = vec![0u8; padding];
        inline_data.extend_from_slice(data);
        let span = DisplayListDataSpan {
            offset: (std::mem::size_of::<C>() + padding) as u32,
            size: data.len() as u32,
        };
        (span, inline_data)
    }

    pub(crate) fn fill_rect(&mut self, rect: IntRect, color: Color) {
        self.append(
            &FillRect {
                rect,
                color,
                compositing_and_blending_operator: CompositingAndBlendingOperator::Normal,
                background_color_animation_effect: libcompositing_rust::display_list::commands::EffectNodeIndex::NONE,
            },
            &[],
        );
    }

    fn fill_rect_clipped_to(&mut self, rect: IntRect, color: Color, clip: &Path) {
        self.builder.append_with_inline_clips(
            &FillRect {
                rect,
                color,
                compositing_and_blending_operator: CompositingAndBlendingOperator::Normal,
                background_color_animation_effect: libcompositing_rust::display_list::commands::EffectNodeIndex::NONE,
            },
            &[],
            ContextRef::default(),
            &[PendingInlineClip::intersecting_path(clip, WindingRule::Nonzero)],
        );
    }

    fn fill_path(&mut self, path: &Path, color: Color) {
        let path_bounding_rect = FloatRect::from_array(path.bounding_box());
        if path_bounding_rect.is_empty() {
            return;
        }
        let (path_data, inline_data) =
            self.data_after_command::<FillPath>(&path.serialize_to_bytes(), std::mem::align_of::<u32>());
        self.append(
            &FillPath {
                path_bounding_rect,
                path_data,
                opacity: 1.0,
                paint_kind: PathPaintKind::Color,
                color,
                paint_style: DisplayListPaintStyle::default(),
                winding_rule: WindingRule::Nonzero,
                should_anti_alias: ShouldAntiAlias::Yes,
            },
            &inline_data,
        );
    }

    fn stroke_path(&mut self, path: &Path, color: Color, thickness: f32, cap_style: CapStyle, join_style: JoinStyle) {
        let path_bounding_rect = FloatRect::from_array(path.bounding_box()).inflated(thickness, thickness);
        if path_bounding_rect.is_empty() {
            return;
        }
        let (path_data, inline_data) =
            self.data_after_command::<StrokePath>(&path.serialize_to_bytes(), std::mem::align_of::<u32>());
        self.append(
            &StrokePath {
                cap_style,
                join_style,
                miter_limit: 4.0,
                dash_array: DisplayListDataSpan::default(),
                dash_offset: 0.0,
                path_bounding_rect,
                path_data,
                opacity: 1.0,
                paint_kind: PathPaintKind::Color,
                color,
                paint_style: DisplayListPaintStyle::default(),
                thickness,
                should_anti_alias: ShouldAntiAlias::Yes,
            },
            &inline_data,
        );
    }

    pub(crate) fn draw_label(&mut self, label: &OverlayLabel, baseline_origin: FloatPoint, color: Color, scale: f32) {
        if label.glyph_ids.is_empty() {
            return;
        }
        let glyphs: Vec<DisplayListGlyph> = label
            .glyph_ids
            .iter()
            .zip(&label.glyph_x_positions)
            .map(|(glyph_id, x)| DisplayListGlyph {
                position: point(
                    (baseline_origin.x + x) / scale,
                    baseline_origin.y / scale - label.font_ascent,
                ),
                glyph_id: *glyph_id,
            })
            .collect();
        let mut glyph_bytes = vec![0u8; glyphs.len() * std::mem::size_of::<DisplayListGlyph>()];
        for (index, glyph) in glyphs.iter().enumerate() {
            let start = index * std::mem::size_of::<DisplayListGlyph>();
            glyph.write_ffi_bytes(&mut glyph_bytes[start..start + std::mem::size_of::<DisplayListGlyph>()]);
        }
        let (glyph_span, inline_data) =
            self.data_after_command::<DrawGlyphRun>(&glyph_bytes, std::mem::align_of::<DisplayListGlyph>());
        let rect = enclosing_int_rect(FloatRect::new(
            baseline_origin.x,
            baseline_origin.y + label.ascent,
            label.width,
            label.descent - label.ascent,
        ))
        .inflated(2, 2);
        self.append(
            &DrawGlyphRun {
                stroke_width: 0.0,
                font_id: FontResourceId(label.font_id),
                glyphs: glyph_span,
                rect,
                glyph_bounding_rect: rect,
                translation: FloatPoint::default(),
                scale,
                color,
                orientation: GlyphRunOrientation::Horizontal,
                font_smoothing: 0,
            },
            &inline_data,
        );
    }
}

const fn point(x: f32, y: f32) -> FloatPoint {
    FloatPoint { x, y }
}

fn rounded_rect_path(rect: FloatRect, radius: f32) -> Path {
    let radius = radius.min(rect.width / 2.0).min(rect.height / 2.0);
    let (left, top, right, bottom) = (rect.x, rect.y, rect.right(), rect.bottom());
    let mut path = Path::new();
    path.move_to(point(left + radius, top));
    path.line_to(point(right - radius, top));
    path.arc_to(point(right, top + radius), radius, false, true);
    path.line_to(point(right, bottom - radius));
    path.arc_to(point(right - radius, bottom), radius, false, true);
    path.line_to(point(left + radius, bottom));
    path.arc_to(point(left, bottom - radius), radius, false, true);
    path.line_to(point(left, top + radius));
    path.arc_to(point(left + radius, top), radius, false, true);
    path.close();
    path
}

fn circle_path(center: FloatPoint, radius: f32) -> Path {
    let mut path = Path::new();
    path.move_to(point(center.x + radius, center.y));
    path.arc_to(point(center.x - radius, center.y), radius, false, true);
    path.arc_to(point(center.x + radius, center.y), radius, false, true);
    path.close();
    path
}

fn rect_center(rect: IntRect) -> FloatPoint {
    // An odd size centers on the pixel below and to the right of the middle, as the integer rects of the painter do.
    point((rect.x + rect.width / 2) as f32, (rect.y + rect.height / 2) as f32)
}

// These colors are equivalent to those produced by UI/Qt/ChromeStyle.cpp in light mode. The compositor cannot use
// those colors directly because it does not depend on Qt, so their resolved values are copied here.
const DEBUGGER_OVERLAY_COLOR: Color = Color::from_rgba(0xee, 0xee, 0xef, 168);
const DEBUGGER_TOOLBAR_COLOR: Color = Color::from_rgba(0xff, 0xff, 0xff, 255);
const DEBUGGER_TOOLBAR_BORDER_COLOR: Color = Color::from_rgba(0xce, 0xce, 0xcf, 255);
const DEBUGGER_BUTTON_HOVER_COLOR: Color = Color::from_rgba(0xf1, 0xf1, 0xf2, 255);
const DEBUGGER_TEXT_COLOR: Color = Color::from_rgba(0x18, 0x1d, 0x24, 255);
const DEBUGGER_SHADOW_COLOR: Color = Color::from_rgba(0x18, 0x1d, 0x24, 66);

fn record_paused_debugger_overlay(
    builder: &mut DisplayListBuilder,
    viewport_size: IntSize,
    device_pixel_ratio: f64,
    state: &PausedDebuggerOverlayState,
    label: Option<&OverlayLabel>,
) {
    let mut recorder = OverlayRecorder {
        builder,
        clip_of_appended_commands: None,
    };
    let geometry: PausedDebuggerOverlayGeometry = paused_debugger_overlay_geometry(viewport_size, device_pixel_ratio);
    let radius = 1.0f32.max((4.0 * device_pixel_ratio) as f32);

    recorder.fill_rect(
        IntRect::new(0, 0, viewport_size.width, viewport_size.height),
        DEBUGGER_OVERLAY_COLOR,
    );

    let mut shadow_rect = geometry.toolbar;
    shadow_rect.y += scaled_overlay_length(2, device_pixel_ratio);
    recorder.fill_path(
        &rounded_rect_path(shadow_rect.to_float(), radius),
        DEBUGGER_SHADOW_COLOR,
    );

    let toolbar_path = rounded_rect_path(geometry.toolbar.to_float(), radius);
    recorder.fill_path(&toolbar_path, DEBUGGER_TOOLBAR_COLOR);

    if let Some(hovered_action) = state.hovered_action {
        let hovered_button = match hovered_action {
            PausedDebuggerOverlayAction::StepOver => geometry.step_over_button,
            PausedDebuggerOverlayAction::Continue => geometry.continue_button,
        };
        recorder.fill_rect_clipped_to(hovered_button, DEBUGGER_BUTTON_HOVER_COLOR, &toolbar_path);
    }

    let line_thickness = 1.0f64.max(device_pixel_ratio) as f32;
    recorder.stroke_path(
        &toolbar_path,
        DEBUGGER_TOOLBAR_BORDER_COLOR,
        line_thickness,
        CapStyle::Butt,
        JoinStyle::Miter,
    );

    let divider_inset = scaled_overlay_length(10, device_pixel_ratio) as f32;
    let divider_x = geometry.step_over_button.x as f32;
    let mut divider = Path::new();
    divider.move_to(point(divider_x, geometry.toolbar.y as f32 + divider_inset));
    divider.line_to(point(divider_x, geometry.toolbar.bottom() as f32 - divider_inset));
    recorder.stroke_path(
        &divider,
        DEBUGGER_TOOLBAR_BORDER_COLOR,
        line_thickness,
        CapStyle::Butt,
        JoinStyle::Miter,
    );

    if let Some(label) = label {
        let message = geometry.message;
        let label_x = message.x as f32 + (message.width as f32 - label.width) / 2.0;
        let label_y = rect_center(message).y - (label.ascent + label.descent) / 2.0;
        recorder.draw_label(
            label,
            point(label_x, label_y),
            DEBUGGER_TEXT_COLOR,
            device_pixel_ratio as f32,
        );
    }

    let icon_size = 8.0f64.max(16.0 * device_pixel_ratio) as f32;

    // Step over: an arc over a dot, with an arrow at its end.
    let center = rect_center(geometry.step_over_button);
    let left = center.x - icon_size / 2.0;
    let top = center.y - icon_size / 2.0;
    let right = center.x + icon_size / 2.0;
    let mut arc = Path::new();
    arc.move_to(point(left + icon_size / 8.0, top + icon_size * 0.55));
    arc.cubic_bezier_curve_to(
        point(left + icon_size / 8.0, top + icon_size * 0.15),
        point(right - icon_size / 5.0, top + icon_size * 0.15),
        point(right - icon_size / 5.0, top + icon_size * 0.55),
    );
    recorder.stroke_path(
        &arc,
        DEBUGGER_TEXT_COLOR,
        line_thickness,
        CapStyle::Round,
        JoinStyle::Round,
    );
    let arrow_width = icon_size / 2.5;
    let mut arrow = Path::new();
    arrow.move_to(point(right - arrow_width, top + icon_size * 0.55));
    arrow.line_to(point(right, top + icon_size * 0.55));
    arrow.line_to(point(right - arrow_width / 2.0, top + icon_size * 0.8));
    arrow.close();
    recorder.fill_path(&arrow, DEBUGGER_TEXT_COLOR);
    let dot_size = 2.0f32.max(line_thickness * 2.0);
    recorder.fill_path(
        &circle_path(point(center.x, center.y + icon_size / 3.0), dot_size / 2.0),
        DEBUGGER_TEXT_COLOR,
    );

    // Continue: a triangle pointing along the line.
    let center = rect_center(geometry.continue_button);
    let icon_left = center.x - icon_size / 2.0;
    let icon_top = center.y - icon_size / 2.0;
    let mut triangle = Path::new();
    triangle.move_to(point(icon_left + icon_size / 4.0, icon_top + icon_size / 8.0));
    triangle.line_to(point(
        icon_left + icon_size / 4.0,
        icon_top + icon_size - icon_size / 8.0,
    ));
    triangle.line_to(point(
        icon_left + icon_size - icon_size / 8.0,
        icon_top + icon_size / 2.0,
    ));
    triangle.close();
    recorder.fill_path(&triangle, DEBUGGER_TEXT_COLOR);
}

// A step of an icon's outline, on its grid of 16 units.
#[derive(Clone, Copy)]
enum IconStep {
    Move(f32, f32),
    Line(f32, f32),
    Quadratic(f32, f32, f32, f32),
}

const PICTURE_IN_PICTURE_BUTTON_COLOR: Color = Color::from_rgba(0, 0, 0, 115);
const PICTURE_IN_PICTURE_ICON_COLOR: Color = Color::from_rgba(0xff, 0xff, 0xff, 255);
const PICTURE_IN_PICTURE_HOVERED_ICON_COLOR: Color = Color::from_rgba(0xe0, 0xd4, 0xff, 255);

// Records the controls, answering the rect that holds them.
fn record_picture_in_picture_controls(
    builder: &mut DisplayListBuilder,
    viewport_size: IntSize,
    device_pixel_ratio: f64,
    state: &PictureInPictureControlsState,
) -> IntRect {
    let mut recorder = OverlayRecorder {
        builder,
        clip_of_appended_commands: None,
    };
    let geometry = picture_in_picture_controls_geometry(viewport_size, device_pixel_ratio);

    // The icons are stroked on a grid of 16 units, and drawn at the given size in points.
    let mut record_button =
        |button: IntRect, control: PictureInPictureControl, icon: &[IconStep], icon_points: f32, stroke_units: f32| {
            let center = point(
                button.x as f32 + button.width as f32 / 2.0,
                button.y as f32 + button.height as f32 / 2.0,
            );
            recorder.fill_path(
                &circle_path(center, button.width as f32 / 2.0),
                PICTURE_IN_PICTURE_BUTTON_COLOR,
            );

            let icon_size = icon_points * device_pixel_ratio as f32;
            let unit = icon_size / 16.0;
            let at = |x: f32, y: f32| {
                point(
                    center.x - icon_size / 2.0 + x * unit,
                    center.y - icon_size / 2.0 + y * unit,
                )
            };
            let mut path = Path::new();
            for step in icon {
                match *step {
                    IconStep::Move(x, y) => path.move_to(at(x, y)),
                    IconStep::Line(x, y) => path.line_to(at(x, y)),
                    IconStep::Quadratic(control_x, control_y, x, y) => {
                        path.quadratic_bezier_curve_to(at(control_x, control_y), at(x, y));
                    }
                }
            }
            let color = if state.hovered_control == Some(control) {
                PICTURE_IN_PICTURE_HOVERED_ICON_COLOR
            } else {
                PICTURE_IN_PICTURE_ICON_COLOR
            };
            recorder.stroke_path(&path, color, stroke_units * unit, CapStyle::Round, JoinStyle::Round);
        };

    // An arrow out of a box, toward its top right corner.
    let back_to_tab_icon = [
        IconStep::Move(9.5, 2.5),
        IconStep::Line(13.5, 2.5),
        IconStep::Line(13.5, 6.5),
        IconStep::Move(13.5, 2.5),
        IconStep::Line(8.0, 8.0),
        IconStep::Move(12.0, 9.5),
        IconStep::Line(12.0, 12.5),
        IconStep::Quadratic(12.0, 13.5, 11.0, 13.5),
        IconStep::Line(3.5, 13.5),
        IconStep::Quadratic(2.5, 13.5, 2.5, 12.5),
        IconStep::Line(2.5, 5.0),
        IconStep::Quadratic(2.5, 4.0, 3.5, 4.0),
        IconStep::Line(6.5, 4.0),
    ];
    record_button(
        geometry.back_to_tab_button,
        PictureInPictureControl::BackToTab,
        &back_to_tab_icon,
        14.0,
        1.6,
    );

    let close_icon = [
        IconStep::Move(4.0, 4.0),
        IconStep::Line(12.0, 12.0),
        IconStep::Move(12.0, 4.0),
        IconStep::Line(4.0, 12.0),
    ];
    record_button(
        geometry.close_button,
        PictureInPictureControl::Close,
        &close_icon,
        11.0,
        2.0,
    );

    geometry.buttons_bounds()
}
