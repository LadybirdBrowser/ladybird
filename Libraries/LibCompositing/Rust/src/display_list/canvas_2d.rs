/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The tape of a 2D canvas: the records that a recorder writes for the commands of the canvas, and how the compositor
//! reads a tape that it received.

use super::builder::{HEADER_SIZE, append_record, append_record_with_inline_data, for_each_command, read_command};
use super::canvas_2d_replay::values_of_span;
use super::commands::*;
use super::ffi_bytes::FfiBytes;
use super::nested_records::span_bytes;
use libgfx_rust::filter::Filter;
use libgfx_rust::path::Path;
use libgfx_rust::{
    AffineTransform, CapStyle, Color, CompositingAndBlendingOperator, FloatPoint, FloatRect, IntPoint, IntSize,
    JoinStyle, ScalingMode, WindingRule,
};

/// The stops of a gradient, as parallel arrays of colors and positions.
#[derive(Clone, Copy, Debug, Default)]
pub struct ColorStops<'a> {
    pub colors: &'a [Color],
    pub positions: &'a [f32],
}

/// The fill or stroke style of a draw. A pattern names its image by the id it travels with beside the tape.
#[derive(Clone, Copy, Debug)]
pub enum Paint<'a> {
    Color(Color),
    LinearGradient {
        start_point: FloatPoint,
        end_point: FloatPoint,
        color_stops: ColorStops<'a>,
    },
    RadialGradient {
        start_center: FloatPoint,
        start_radius: f32,
        end_center: FloatPoint,
        end_radius: f32,
        color_stops: ColorStops<'a>,
    },
    ConicGradient {
        center: FloatPoint,
        start_angle: f32,
        color_stops: ColorStops<'a>,
    },
    Pattern {
        image: Option<ImageFrameResourceId>,
        repetition: Canvas2DPatternRepetition,
        transform: Option<AffineTransform>,
        smoothing_enabled: bool,
    },
}

/// How a draw composites: the serialized filter graph of the context if it has one, the global alpha, the
/// compositing and blending operator, and the shadow that the draw casts if it casts one.
#[derive(Clone, Copy, Debug)]
pub struct Compositing<'a> {
    pub filter: Option<&'a [u8]>,
    pub filter_in_bitmap_space: bool,
    pub global_alpha: f32,
    pub compositing_and_blending_operator: CompositingAndBlendingOperator,
    pub shadow: Option<Canvas2DShadow>,
}

impl Default for Compositing<'_> {
    fn default() -> Self {
        Self {
            filter: None,
            filter_in_bitmap_space: false,
            global_alpha: 1.0,
            compositing_and_blending_operator: CompositingAndBlendingOperator::SourceOver,
            shadow: None,
        }
    }
}

impl Compositing<'_> {
    // OPTIMIZATION: A solid source-over draw with no effects can leave the gradient, pattern,
    //               shadow and filter fields out of its record.
    fn solid_source_over(&self, paint: &Paint) -> Option<Color> {
        if let Paint::Color(color) = *paint
            && self.filter.is_none()
            && self.shadow.is_none()
            && self.compositing_and_blending_operator == CompositingAndBlendingOperator::SourceOver
        {
            return Some(color);
        }
        None
    }

    /// Whether an opaque color drawn like this is what every pixel that it covers ends up as.
    pub fn replaces_what_is_below_with_opaque_color(&self) -> bool {
        self.filter.is_none()
            && self.shadow.is_none()
            && self.global_alpha >= 1.0
            && matches!(
                self.compositing_and_blending_operator,
                CompositingAndBlendingOperator::SourceOver | CompositingAndBlendingOperator::Copy
            )
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Stroke<'a> {
    pub thickness: f32,
    pub cap_style: CapStyle,
    pub join_style: JoinStyle,
    pub miter_limit: f32,
    pub dash_array: &'a [f32],
    pub dash_offset: f32,
}

// The data a record carries after its command struct, which it writes to the tape in place. Its spans are offsets into
// the payload, which starts with the struct, at a multiple of the command alignment.
struct InlineData<'a> {
    bytes: &'a mut Vec<u8>,
    payload_start: usize,
}

impl InlineData<'_> {
    /// Pads the data to the alignment, and gives the offset in the payload that the next data starts at.
    fn align_to(&mut self, alignment: usize) -> usize {
        let offset = (self.bytes.len() - self.payload_start).next_multiple_of(alignment);
        self.bytes.resize(self.payload_start + offset, 0);
        offset
    }

    fn span(offset: usize, size: usize) -> DisplayListDataSpan {
        DisplayListDataSpan {
            offset: u32::try_from(offset).expect("canvas 2D record exceeds u32"),
            size: u32::try_from(size).expect("canvas 2D record exceeds u32"),
        }
    }

    fn append(&mut self, data: &[u8], alignment: usize) -> DisplayListDataSpan {
        if data.is_empty() {
            return DisplayListDataSpan::default();
        }
        let offset = self.align_to(alignment);
        self.bytes.extend_from_slice(data);
        Self::span(offset, data.len())
    }

    fn append_objects<T: FfiBytes>(&mut self, objects: &[T]) -> DisplayListDataSpan {
        let size = std::mem::size_of_val(objects);
        if size == 0 {
            return DisplayListDataSpan::default();
        }
        let offset = self.align_to(std::mem::align_of::<T>());
        let start = self.bytes.len();
        self.bytes.resize(start + size, 0);
        let object_size = std::mem::size_of::<T>();
        for (object, out) in objects.iter().zip(self.bytes[start..].chunks_exact_mut(object_size)) {
            object.write_ffi_bytes(out);
        }
        Self::span(offset, size)
    }

    fn append_paint(&mut self, paint: &Paint) -> Canvas2DPaint {
        let mut record = Canvas2DPaint::default();
        let append_color_stops = |inline_data: &mut Self, color_stops: &ColorStops| {
            debug_assert_eq!(color_stops.colors.len(), color_stops.positions.len());
            DisplayListGradientColorStops {
                colors: inline_data.append_objects(color_stops.colors),
                positions: inline_data.append_objects(color_stops.positions),
                repeating: false,
            }
        };
        match *paint {
            Paint::Color(color) => {
                record.kind = Canvas2DPaintKind::Color;
                record.color = color;
            }
            Paint::LinearGradient {
                start_point,
                end_point,
                color_stops,
            } => {
                record.kind = Canvas2DPaintKind::LinearGradient;
                record.start_point = start_point;
                record.end_point = end_point;
                record.color_stops = append_color_stops(self, &color_stops);
            }
            Paint::RadialGradient {
                start_center,
                start_radius,
                end_center,
                end_radius,
                color_stops,
            } => {
                record.kind = Canvas2DPaintKind::RadialGradient;
                record.start_point = start_center;
                record.start_radius = start_radius;
                record.end_point = end_center;
                record.end_radius = end_radius;
                record.color_stops = append_color_stops(self, &color_stops);
            }
            Paint::ConicGradient {
                center,
                start_angle,
                color_stops,
            } => {
                record.kind = Canvas2DPaintKind::ConicGradient;
                record.start_point = center;
                record.start_angle = start_angle;
                record.color_stops = append_color_stops(self, &color_stops);
            }
            Paint::Pattern {
                image,
                repetition,
                transform,
                smoothing_enabled,
            } => {
                record.kind = Canvas2DPaintKind::Pattern;
                record.pattern_has_image = image.is_some();
                record.pattern_smoothing_disabled = !smoothing_enabled;
                record.pattern_image_id = image.unwrap_or_default();
                record.pattern_repetition = repetition;
                record.pattern_transform = transform.into();
            }
        }
        record
    }

    fn append_compositing(&mut self, compositing: &Compositing) -> Canvas2DCompositing {
        Canvas2DCompositing {
            filter: compositing
                .filter
                .map_or_else(DisplayListDataSpan::default, |filter| self.append(filter, 1)),
            has_filter: compositing.filter.is_some(),
            filter_in_bitmap_space: compositing.filter_in_bitmap_space,
            global_alpha: compositing.global_alpha,
            compositing_and_blending_operator: compositing.compositing_and_blending_operator,
            has_shadow: compositing.shadow.is_some(),
            shadow: compositing.shadow.unwrap_or_default(),
        }
    }

    fn append_path(&mut self, serialize: impl FnOnce(&mut Vec<u8>)) -> DisplayListDataSpan {
        let offset = self.align_to(std::mem::align_of::<u32>());
        let start = self.bytes.len();
        serialize(self.bytes);
        Self::span(offset, self.bytes.len() - start)
    }
}

/// Appends the records of the commands of a 2D canvas to a tape.
pub struct TapeWriter<'a> {
    bytes: &'a mut Vec<u8>,
}

impl<'a> TapeWriter<'a> {
    pub fn new(tape: &'a mut Vec<u8>) -> Self {
        Self { bytes: tape }
    }

    pub fn bytes(&self) -> &[u8] {
        self.bytes
    }

    fn append_with_inline_data<C: DisplayListCommand>(&mut self, write: impl FnOnce(&mut InlineData<'_>) -> C) {
        append_record_with_inline_data(self.bytes, |bytes, payload_start| {
            write(&mut InlineData { bytes, payload_start })
        });
    }

    fn append_plain<C: DisplayListCommand>(&mut self, command: &C) {
        append_record(self.bytes, command, &[]);
    }

    pub fn fill_path(&mut self, path: &Path, paint: &Paint, winding_rule: WindingRule, compositing: &Compositing) {
        if let Some(color) = compositing.solid_source_over(paint) {
            self.append_with_inline_data(|inline_data| Canvas2DSolidFillPath {
                path_data: inline_data.append_path(|bytes| path.serialize_into(bytes)),
                color,
                global_alpha: compositing.global_alpha,
                winding_rule,
            });
            return;
        }
        self.append_with_inline_data(|inline_data| Canvas2DFillPath {
            path_data: inline_data.append_path(|bytes| path.serialize_into(bytes)),
            paint: inline_data.append_paint(paint),
            winding_rule,
            compositing: inline_data.append_compositing(compositing),
        });
    }

    pub fn stroke_path(&mut self, path: &Path, paint: &Paint, stroke: &Stroke, compositing: &Compositing) {
        if stroke.dash_array.is_empty()
            && let Some(color) = compositing.solid_source_over(paint)
        {
            self.append_with_inline_data(|inline_data| Canvas2DSolidStrokePath {
                path_data: inline_data.append_path(|bytes| path.serialize_for_canvas_stroke_into(bytes)),
                color,
                global_alpha: compositing.global_alpha,
                thickness: stroke.thickness,
                cap_style: stroke.cap_style,
                join_style: stroke.join_style,
                miter_limit: stroke.miter_limit,
            });
            return;
        }
        self.append_with_inline_data(|inline_data| Canvas2DStrokePath {
            path_data: inline_data.append_path(|bytes| path.serialize_for_canvas_stroke_into(bytes)),
            paint: inline_data.append_paint(paint),
            thickness: stroke.thickness,
            cap_style: stroke.cap_style,
            join_style: stroke.join_style,
            miter_limit: stroke.miter_limit,
            dash_array: inline_data.append_objects(stroke.dash_array),
            dash_offset: stroke.dash_offset,
            compositing: inline_data.append_compositing(compositing),
        });
    }

    pub fn draw_glyph_runs(
        &mut self,
        runs: &[Canvas2DGlyphRun],
        glyphs: &[DisplayListGlyph],
        translation: FloatPoint,
        horizontal_scale: f32,
        paint: &Paint,
        compositing: &Compositing,
    ) {
        self.append_with_inline_data(|inline_data| Canvas2DDrawGlyphRuns {
            runs: inline_data.append_objects(runs),
            glyphs: inline_data.append_objects(glyphs),
            translation,
            horizontal_scale,
            paint: inline_data.append_paint(paint),
            compositing: inline_data.append_compositing(compositing),
        });
    }

    pub fn clear_rect(&mut self, rect: FloatRect, color: Color) {
        self.append_plain(&Canvas2DClearRect { rect, color });
    }

    pub fn draw_image_frame(
        &mut self,
        frame_id: ImageFrameResourceId,
        dst_rect: FloatRect,
        src_rect: FloatRect,
        scaling_mode: ScalingMode,
        compositing: &Compositing,
    ) {
        self.append_with_inline_data(|inline_data| Canvas2DDrawImageFrame {
            frame_id,
            dst_rect,
            src_rect,
            scaling_mode,
            compositing: inline_data.append_compositing(compositing),
        });
    }

    pub fn draw_canvas(
        &mut self,
        source_canvas_id: CanvasId,
        dst_rect: FloatRect,
        src_rect: FloatRect,
        scaling_mode: ScalingMode,
        compositing: &Compositing,
    ) {
        self.append_with_inline_data(|inline_data| Canvas2DDrawCanvas {
            source_canvas_id,
            dst_rect,
            src_rect,
            scaling_mode,
            compositing: inline_data.append_compositing(compositing),
        });
    }

    pub fn draw_video_frame(
        &mut self,
        video_sink_handle: u64,
        generation: u64,
        dst_rect: FloatRect,
        src_rect: FloatRect,
        scaling_mode: ScalingMode,
        compositing: &Compositing,
    ) {
        self.append_with_inline_data(|inline_data| Canvas2DDrawVideoFrame {
            video_sink_handle,
            generation,
            dst_rect,
            src_rect,
            scaling_mode,
            compositing: inline_data.append_compositing(compositing),
        });
    }

    pub fn set_transform(&mut self, transform: AffineTransform) {
        self.append_plain(&Canvas2DSetTransform { transform });
    }

    pub fn save(&mut self) {
        self.append_plain(&Canvas2DSave::default());
    }

    pub fn restore(&mut self) {
        self.append_plain(&Canvas2DRestore::default());
    }

    pub fn clip_path(&mut self, path: &Path, winding_rule: WindingRule) {
        self.append_with_inline_data(|inline_data| Canvas2DClipPath {
            path_data: inline_data.append_path(|bytes| path.serialize_into(bytes)),
            winding_rule,
        });
    }

    pub fn reset(&mut self) {
        self.append_plain(&Canvas2DReset::default());
    }

    pub fn clear_canvas(&mut self, color: Color) {
        self.append_plain(&Canvas2DClearCanvas { color });
    }

    pub fn put_image_frame(
        &mut self,
        frame_id: ImageFrameResourceId,
        position: IntPoint,
        replaces_every_pixel_of_canvas: bool,
    ) {
        self.append_plain(&Canvas2DPutImageFrame {
            frame_id,
            position,
            replaces_every_pixel_of_canvas,
        });
    }

    /// Writes `pixels`, the rows of unpremultiplied RGBA8888 pixels of a size, one after another, at the position.
    pub fn put_pixels(
        &mut self,
        pixels: &[u8],
        position: IntPoint,
        size: IntSize,
        color_space: Canvas2DColorSpace,
        replaces_every_pixel_of_canvas: bool,
    ) {
        self.append_with_inline_data(|inline_data| Canvas2DPutPixels {
            pixels: inline_data.append(pixels, 4),
            position,
            size,
            color_space,
            replaces_every_pixel_of_canvas,
        });
    }
}

/// Calls `play` with the type and the payload of each record of a tape that passed `validate_canvas_2d_tape`, in order.
pub fn for_each_canvas_2d_command<'a>(tape: &'a [u8], mut play: impl FnMut(DisplayListCommandType, &'a [u8])) {
    for_each_command(tape, |header, _, payload| {
        debug_assert!(header.command_type.is_canvas_2d());
        play(header.command_type, payload);
    });
}

/// Whether the command only changes the state that later commands draw with.
fn only_changes_state(command_type: DisplayListCommandType) -> bool {
    matches!(
        command_type,
        DisplayListCommandType::Canvas2DSetTransform
            | DisplayListCommandType::Canvas2DSave
            | DisplayListCommandType::Canvas2DRestore
            | DisplayListCommandType::Canvas2DClipPath
            | DisplayListCommandType::Canvas2DReset
    )
}

fn replaces_every_pixel_of_canvas(command_type: DisplayListCommandType, payload: &[u8]) -> bool {
    match command_type {
        DisplayListCommandType::Canvas2DClearCanvas => true,
        DisplayListCommandType::Canvas2DPutImageFrame => {
            read_command::<Canvas2DPutImageFrame>(payload).replaces_every_pixel_of_canvas
        }
        DisplayListCommandType::Canvas2DPutPixels => {
            read_command::<Canvas2DPutPixels>(payload).replaces_every_pixel_of_canvas
        }
        _ => false,
    }
}

/// The commands of a valid tape that leave the state that later commands draw with as the whole tape does: without those
/// that draw, and without what a restore of the tape undoes.
pub fn state_commands_of_canvas_2d_tape(tape: &[u8]) -> Vec<u8> {
    let mut state_commands = Vec::new();
    let mut lengths_at_open_saves = Vec::new();
    for_each_command(tape, |header, offset, payload| {
        if !only_changes_state(header.command_type) {
            return;
        }
        match header.command_type {
            DisplayListCommandType::Canvas2DSave => lengths_at_open_saves.push(state_commands.len()),
            DisplayListCommandType::Canvas2DRestore => {
                if let Some(length_at_save) = lengths_at_open_saves.pop() {
                    state_commands.truncate(length_at_save);
                    return;
                }
            }
            DisplayListCommandType::Canvas2DReset => {
                state_commands.clear();
                lengths_at_open_saves.clear();
            }
            _ => {}
        }
        state_commands.extend_from_slice(&tape[offset..offset + HEADER_SIZE + payload.len()]);
    });
    state_commands
}

/// Drops the draws of a valid tape that a later command of it replaces every pixel of. The tape then starts over with
/// that command, whatever the canvas held before.
pub fn drop_overwritten_draws_of_canvas_2d_tape(tape: &mut Vec<u8>) {
    let mut start_of_what_is_kept = 0;
    for_each_command(tape, |header, offset, payload| {
        if replaces_every_pixel_of_canvas(header.command_type, payload) {
            start_of_what_is_kept = offset;
        }
    });
    if start_of_what_is_kept > 0 {
        let state_commands = state_commands_of_canvas_2d_tape(&tape[..start_of_what_is_kept]);
        tape.splice(..start_of_what_is_kept, state_commands);
        tape.shrink_to_fit();
    }
}

/// What the commands of a tape do, and the IDs of what they draw that travels beside the tape, each of them once.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Canvas2DTapeSummary {
    /// Whether the commands draw, rather than only change the state that later commands draw with.
    pub draws: bool,
    /// Whether some command replaces every pixel of the canvas.
    pub replaces_every_pixel: bool,
    pub draws_video_frames: bool,
    pub font_ids: Vec<u64>,
    pub image_frame_ids: Vec<u64>,
    pub canvas_ids: Vec<u64>,
}

impl Canvas2DTapeSummary {
    /// The summary of a tape that passed `validate_canvas_2d_tape`.
    pub fn of(tape: &[u8]) -> Self {
        let mut summary = Self::default();
        for_each_canvas_2d_command(tape, |command_type, payload| {
            summary.note_command(command_type, payload);
        });
        for ids in [
            &mut summary.font_ids,
            &mut summary.image_frame_ids,
            &mut summary.canvas_ids,
        ] {
            ids.sort_unstable();
            ids.dedup();
        }
        summary
    }

    fn note_command(&mut self, command_type: DisplayListCommandType, payload: &[u8]) {
        self.draws |= !only_changes_state(command_type);
        self.replaces_every_pixel |= replaces_every_pixel_of_canvas(command_type, payload);
        match command_type {
            DisplayListCommandType::Canvas2DFillPath => {
                let command: Canvas2DFillPath = read_command(payload);
                self.note_paint(&command.paint);
                self.note_compositing(payload, &command.compositing);
            }
            DisplayListCommandType::Canvas2DStrokePath => {
                let command: Canvas2DStrokePath = read_command(payload);
                self.note_paint(&command.paint);
                self.note_compositing(payload, &command.compositing);
            }
            DisplayListCommandType::Canvas2DDrawGlyphRuns => {
                let command: Canvas2DDrawGlyphRuns = read_command(payload);
                let runs = values_of_span::<Canvas2DGlyphRun>(payload, command.runs);
                self.font_ids.extend(runs.iter().map(|run| run.font_id.0));
                self.note_paint(&command.paint);
                self.note_compositing(payload, &command.compositing);
            }
            DisplayListCommandType::Canvas2DDrawImageFrame => {
                let command: Canvas2DDrawImageFrame = read_command(payload);
                self.image_frame_ids.push(command.frame_id.0);
                self.note_compositing(payload, &command.compositing);
            }
            DisplayListCommandType::Canvas2DPutImageFrame => {
                let command: Canvas2DPutImageFrame = read_command(payload);
                self.image_frame_ids.push(command.frame_id.0);
            }
            DisplayListCommandType::Canvas2DDrawCanvas => {
                let command: Canvas2DDrawCanvas = read_command(payload);
                self.canvas_ids.push(command.source_canvas_id.0);
                self.note_compositing(payload, &command.compositing);
            }
            DisplayListCommandType::Canvas2DDrawVideoFrame => {
                self.draws_video_frames = true;
                self.note_compositing(payload, &read_command::<Canvas2DDrawVideoFrame>(payload).compositing);
            }
            _ => {}
        }
    }

    fn note_paint(&mut self, paint: &Canvas2DPaint) {
        if paint.kind == Canvas2DPaintKind::Pattern && paint.pattern_has_image {
            self.image_frame_ids.push(paint.pattern_image_id.0);
        }
    }

    fn note_compositing(&mut self, payload: &[u8], compositing: &Canvas2DCompositing) {
        if !compositing.has_filter {
            return;
        }
        if let Some(filter) = Filter::deserialize(span_bytes(payload, compositing.filter)) {
            filter.for_each_image_frame_id(&mut |id| self.image_frame_ids.push(id));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::display_list::builder::read_header;
    use crate::display_list::storage::write_run_with_zeroed_padding;
    use crate::display_list::validate::validate_canvas_2d_tape;
    use crate::display_list::validate::validate_tape;
    use libgfx_rust::IntRect;

    fn records(tape: &[u8]) -> Vec<(DisplayListCommandType, Vec<u8>)> {
        let mut records = Vec::new();
        for_each_command(tape, |header, _, payload| {
            records.push((header.command_type, payload.to_vec()));
        });
        records
    }

    fn triangle() -> Path {
        let mut path = Path::new();
        path.move_to(FloatPoint { x: 1.0, y: 2.0 });
        path.line_to(FloatPoint { x: 5.0, y: 2.0 });
        path.line_to(FloatPoint { x: 3.0, y: 6.0 });
        path.close();
        path
    }

    fn linear_gradient<'a>(colors: &'a [Color], positions: &'a [f32]) -> Paint<'a> {
        Paint::LinearGradient {
            start_point: FloatPoint { x: 1.0, y: 2.0 },
            end_point: FloatPoint { x: 3.0, y: 4.0 },
            color_stops: ColorStops { colors, positions },
        }
    }

    #[test]
    fn a_solid_fill_keeps_its_color_alpha_and_winding_rule() {
        let path = triangle();
        let color = Color(0x8070_5030);
        let mut tape = Vec::new();
        let mut writer = TapeWriter::new(&mut tape);
        let compositing = Compositing {
            global_alpha: 0.375,
            ..Compositing::default()
        };
        writer.fill_path(&path, &Paint::Color(color), WindingRule::EvenOdd, &compositing);
        assert_eq!(validate_canvas_2d_tape(writer.bytes()), Ok(()));
        let compact = records(writer.bytes());
        assert_eq!(compact[0].0, DisplayListCommandType::Canvas2DSolidFillPath);
        let payload = &compact[0].1;
        let command = read_command::<Canvas2DSolidFillPath>(payload);
        assert_eq!(span_bytes(payload, command.path_data), path.serialize_to_bytes());
        assert_eq!(command.color, color);
        assert_eq!(command.global_alpha, compositing.global_alpha);
        assert_eq!(command.winding_rule, WindingRule::EvenOdd);

        assert!(Canvas2DTapeSummary::of(writer.bytes()).draws);

        let mut invalid = writer.bytes().to_vec();
        let size = HEADER_SIZE
            + std::mem::offset_of!(Canvas2DSolidFillPath, path_data)
            + std::mem::offset_of!(DisplayListDataSpan, size);
        invalid[size..size + 4].copy_from_slice(&u32::MAX.to_ne_bytes());
        assert!(validate_canvas_2d_tape(&invalid).is_err());
        let mut invalid = writer.bytes().to_vec();
        invalid[HEADER_SIZE + std::mem::offset_of!(Canvas2DSolidFillPath, winding_rule)] = 7;
        assert!(validate_canvas_2d_tape(&invalid).is_err());
    }

    #[test]
    fn solid_draws_with_effects_or_other_operators_use_the_general_record() {
        let filter = Filter::blur(2.0, 2.0, None).serialize();
        let path = triangle();
        let paint = Paint::Color(Color(0xff00_0000));
        let stroke = Stroke {
            thickness: 2.0,
            cap_style: CapStyle::Square,
            join_style: JoinStyle::Bevel,
            miter_limit: 8.0,
            dash_array: &[],
            dash_offset: 0.0,
        };
        for compositing in [
            Compositing {
                compositing_and_blending_operator: CompositingAndBlendingOperator::Copy,
                ..Compositing::default()
            },
            Compositing {
                shadow: Some(Canvas2DShadow {
                    color: Color(0xff00_0000),
                    offset_x: 1.0,
                    ..Canvas2DShadow::default()
                }),
                ..Compositing::default()
            },
            Compositing {
                filter: Some(&filter),
                ..Compositing::default()
            },
        ] {
            let mut tape = Vec::new();
            let mut writer = TapeWriter::new(&mut tape);
            writer.fill_path(&path, &paint, WindingRule::Nonzero, &compositing);
            writer.stroke_path(&path, &paint, &stroke, &compositing);
            let commands = records(writer.bytes());
            assert_eq!(commands[0].0, DisplayListCommandType::Canvas2DFillPath);
            assert_eq!(commands[1].0, DisplayListCommandType::Canvas2DStrokePath);
            assert_eq!(validate_canvas_2d_tape(writer.bytes()), Ok(()));
        }
    }

    #[test]
    fn a_fill_carries_its_path_its_paint_and_its_filter_inline() {
        let colors = [Color(0xff00_00ff), Color(0xffff_0000)];
        let positions = [0.0, 1.0];
        let path = triangle();
        let filter = Filter::hue_rotate(90.0, None).serialize();
        let mut tape = Vec::new();
        let mut writer = TapeWriter::new(&mut tape);
        writer.fill_path(
            &path,
            &linear_gradient(&colors, &positions),
            WindingRule::EvenOdd,
            &Compositing {
                filter: Some(&filter),
                filter_in_bitmap_space: true,
                global_alpha: 0.5,
                compositing_and_blending_operator: CompositingAndBlendingOperator::Multiply,
                shadow: None,
            },
        );
        assert_eq!(validate_canvas_2d_tape(writer.bytes()), Ok(()));
        let header = read_header(writer.bytes());
        assert_eq!(header.inline_clip_count, 0);
        let records = records(writer.bytes());
        assert_eq!(records.len(), 1);
        let (command_type, payload) = &records[0];
        assert_eq!(*command_type, DisplayListCommandType::Canvas2DFillPath);
        let command = read_command::<Canvas2DFillPath>(payload);
        assert_eq!(span_bytes(payload, command.path_data), path.serialize_to_bytes());
        assert_eq!(command.path_data.offset % 4, 0);
        assert_eq!(command.paint.kind, Canvas2DPaintKind::LinearGradient);
        assert_eq!(command.paint.end_point, FloatPoint { x: 3.0, y: 4.0 });
        let stop_colors: Vec<u32> = span_bytes(payload, command.paint.color_stops.colors)
            .as_chunks::<4>()
            .0
            .iter()
            .map(|bytes| u32::from_ne_bytes(*bytes))
            .collect();
        assert_eq!(stop_colors, [0xff00_00ff, 0xffff_0000]);
        assert_eq!(command.paint.color_stops.positions.size, 8);
        assert_eq!(command.paint.color_stops.positions.offset % 4, 0);
        assert_eq!(command.winding_rule, WindingRule::EvenOdd);
        assert!(command.compositing.has_filter);
        assert!(command.compositing.filter_in_bitmap_space);
        assert_eq!(span_bytes(payload, command.compositing.filter), filter);
        assert_eq!(command.compositing.global_alpha, 0.5);
        assert_eq!(
            command.compositing.compositing_and_blending_operator,
            CompositingAndBlendingOperator::Multiply
        );
    }

    #[test]
    fn a_record_written_in_place_is_the_record_of_its_command_and_inline_data() {
        let path = triangle();
        let mut tape = Vec::new();
        let mut writer = TapeWriter::new(&mut tape);
        writer.save();
        writer.clip_path(&path, WindingRule::EvenOdd);
        let mut expected = Vec::new();
        append_record(&mut expected, &Canvas2DSave::default(), &[]);
        let path_bytes = path.serialize_to_bytes();
        let struct_size = size_of::<Canvas2DClipPath>();
        let path_offset = struct_size.next_multiple_of(4);
        let mut inline_data = vec![0u8; path_offset - struct_size];
        inline_data.extend_from_slice(&path_bytes);
        append_record(
            &mut expected,
            &Canvas2DClipPath {
                path_data: DisplayListDataSpan {
                    offset: u32::try_from(path_offset).unwrap(),
                    size: u32::try_from(path_bytes.len()).unwrap(),
                },
                winding_rule: WindingRule::EvenOdd,
            },
            &inline_data,
        );
        assert_eq!(writer.bytes(), expected);
    }

    #[test]
    fn records_follow_each_other_in_recording_order() {
        let mut tape = Vec::new();
        let mut writer = TapeWriter::new(&mut tape);
        writer.save();
        writer.set_transform(AffineTransform {
            values: [2.0, 0.0, 0.0, 2.0, 5.0, 6.0],
        });
        writer.clear_rect(FloatRect::new(0.0, 0.0, 10.0, 10.0), Color(0));
        writer.clip_path(&triangle(), WindingRule::Nonzero);
        writer.draw_glyph_runs(
            &[Canvas2DGlyphRun {
                font_id: FontResourceId(7),
                glyph_count: 1,
            }],
            &[DisplayListGlyph {
                position: FloatPoint { x: 1.0, y: 0.0 },
                glyph_id: 42,
            }],
            FloatPoint { x: 10.0, y: 20.0 },
            1.0,
            &Paint::Color(Color(0xff00_ff00)),
            &Compositing::default(),
        );
        writer.restore();
        writer.reset();
        writer.clear_canvas(Color(0xff00_0000));
        assert_eq!(validate_canvas_2d_tape(writer.bytes()), Ok(()));
        let types: Vec<_> = records(writer.bytes())
            .into_iter()
            .map(|(command_type, _)| command_type)
            .collect();
        assert_eq!(
            types,
            [
                DisplayListCommandType::Canvas2DSave,
                DisplayListCommandType::Canvas2DSetTransform,
                DisplayListCommandType::Canvas2DClearRect,
                DisplayListCommandType::Canvas2DClipPath,
                DisplayListCommandType::Canvas2DDrawGlyphRuns,
                DisplayListCommandType::Canvas2DRestore,
                DisplayListCommandType::Canvas2DReset,
                DisplayListCommandType::Canvas2DClearCanvas,
            ]
        );
        assert_eq!(writer.bytes().len() % 8, 0);
    }

    #[test]
    fn the_summary_names_what_the_commands_draw_once() {
        let mut tape = Vec::new();
        let mut writer = TapeWriter::new(&mut tape);
        writer.save();
        writer.clip_path(&triangle(), WindingRule::Nonzero);
        assert_eq!(Canvas2DTapeSummary::of(writer.bytes()), Canvas2DTapeSummary::default());

        let filter = Filter::Image {
            frame_id: 5,
            src_rect: IntRect::new(0, 0, 1, 1),
            dest_rect: IntRect::new(0, 0, 1, 1).to_float(),
            scaling_mode: ScalingMode::NearestNeighbor,
        }
        .serialize();
        let filtered = Compositing {
            filter: Some(&filter),
            ..Compositing::default()
        };
        let pattern = Paint::Pattern {
            image: Some(ImageFrameResourceId(9)),
            repetition: Canvas2DPatternRepetition::Repeat,
            transform: None,
            smoothing_enabled: true,
        };
        let rect = FloatRect::new(0.0, 0.0, 4.0, 4.0);
        for _ in 0..2 {
            let runs = [8, 7, 8].map(|font_id| Canvas2DGlyphRun {
                font_id: FontResourceId(font_id),
                glyph_count: 0,
            });
            writer.draw_glyph_runs(
                &runs,
                &[],
                FloatPoint::default(),
                1.0,
                &pattern,
                &Compositing::default(),
            );
            writer.put_image_frame(ImageFrameResourceId(4), IntPoint { x: 0, y: 0 }, false);
            writer.draw_image_frame(ImageFrameResourceId(6), rect, rect, ScalingMode::Bilinear, &filtered);
            writer.draw_canvas(CanvasId(3), rect, rect, ScalingMode::Bilinear, &filtered);
        }
        assert_eq!(validate_canvas_2d_tape(writer.bytes()), Ok(()));
        assert_eq!(
            Canvas2DTapeSummary::of(writer.bytes()),
            Canvas2DTapeSummary {
                draws: true,
                replaces_every_pixel: false,
                draws_video_frames: false,
                font_ids: vec![7, 8],
                image_frame_ids: vec![4, 5, 6, 9],
                canvas_ids: vec![3],
            }
        );
    }

    #[test]
    fn a_filter_that_the_player_cannot_build_is_rejected() {
        let validate = |filter: &[u8]| {
            let mut tape = Vec::new();
            let mut writer = TapeWriter::new(&mut tape);
            writer.fill_path(
                &triangle(),
                &Paint::Color(Color(0xff00_0000)),
                WindingRule::Nonzero,
                &Compositing {
                    filter: Some(filter),
                    ..Compositing::default()
                },
            );
            validate_canvas_2d_tape(writer.bytes())
        };
        let blur = Filter::blur(2.0, 2.0, None).serialize();
        assert_eq!(validate(&blur), Ok(()));

        let malformed = Err("Display list command has a malformed filter");
        assert_eq!(validate(&[]), malformed);
        assert_eq!(validate(&blur[..blur.len() - 1]), malformed);
        assert_eq!(validate(&[blur.as_slice(), &[0]].concat()), malformed);
        assert_eq!(validate(&[0xff]), malformed);

        let image = Filter::Image {
            frame_id: 1,
            src_rect: IntRect::new(0, 0, 1, 1),
            dest_rect: IntRect::new(0, 0, 1, 1).to_float(),
            scaling_mode: libgfx_rust::ScalingMode::NearestNeighbor,
        };
        // The images of an SVG filter's feImage primitives come with the draw that applies it.
        assert_eq!(
            validate(&Filter::compose(Filter::blur(2.0, 2.0, None), image).serialize()),
            Ok(())
        );
    }

    #[test]
    fn a_draw_without_a_filter_carries_no_filter_bytes() {
        let mut tape = Vec::new();
        let mut writer = TapeWriter::new(&mut tape);
        writer.draw_image_frame(
            ImageFrameResourceId(3),
            FloatRect::new(0.0, 0.0, 4.0, 4.0),
            FloatRect::new(0.0, 0.0, 2.0, 2.0),
            ScalingMode::NearestNeighbor,
            &Compositing::default(),
        );
        let records = records(writer.bytes());
        let command = read_command::<Canvas2DDrawImageFrame>(&records[0].1);
        assert!(!command.compositing.has_filter);
        assert!(command.compositing.filter.is_empty());
        assert_eq!(command.frame_id, ImageFrameResourceId(3));
        assert_eq!(
            records[0].1.len(),
            size_of::<Canvas2DDrawImageFrame>().next_multiple_of(8)
        );
    }

    #[test]
    fn a_solid_stroke_keeps_its_geometry_and_pruned_path() {
        let path = triangle();
        let color = Color(0x8070_5030);
        let mut tape = Vec::new();
        let mut writer = TapeWriter::new(&mut tape);
        let compositing = Compositing {
            global_alpha: 0.375,
            ..Compositing::default()
        };
        let mut stroke = Stroke {
            thickness: 2.5,
            cap_style: CapStyle::Square,
            join_style: JoinStyle::Bevel,
            miter_limit: 8.0,
            dash_array: &[],
            dash_offset: 1.5,
        };
        writer.stroke_path(&path, &Paint::Color(color), &stroke, &compositing);
        assert_eq!(validate_canvas_2d_tape(writer.bytes()), Ok(()));
        let compact = records(writer.bytes());
        assert_eq!(compact[0].0, DisplayListCommandType::Canvas2DSolidStrokePath);
        let payload = &compact[0].1;
        let command = read_command::<Canvas2DSolidStrokePath>(payload);
        let mut bytes = Vec::new();
        path.serialize_for_canvas_stroke_into(&mut bytes);
        assert_eq!(span_bytes(payload, command.path_data), bytes);
        assert_eq!(command.color, color);
        assert_eq!(command.global_alpha, compositing.global_alpha);
        assert_eq!(command.thickness, stroke.thickness);
        assert_eq!(command.cap_style, stroke.cap_style);
        assert_eq!(command.join_style, stroke.join_style);
        assert_eq!(command.miter_limit, stroke.miter_limit);
        assert!(Canvas2DTapeSummary::of(writer.bytes()).draws);
        for offset in [
            std::mem::offset_of!(Canvas2DSolidStrokePath, cap_style),
            std::mem::offset_of!(Canvas2DSolidStrokePath, join_style),
        ] {
            let mut invalid = writer.bytes().to_vec();
            invalid[HEADER_SIZE + offset] = 0xff;
            assert!(validate_canvas_2d_tape(&invalid).is_err());
        }

        let mut dashed_tape = Vec::new();
        let mut writer = TapeWriter::new(&mut dashed_tape);
        stroke.dash_array = &[1.0, 2.0];
        writer.stroke_path(&path, &Paint::Color(color), &stroke, &compositing);
        assert_eq!(
            read_header(writer.bytes()).command_type,
            DisplayListCommandType::Canvas2DStrokePath
        );
    }

    #[test]
    fn a_pattern_without_an_image_says_so() {
        let mut tape = Vec::new();
        let mut writer = TapeWriter::new(&mut tape);
        writer.stroke_path(
            &triangle(),
            &Paint::Pattern {
                image: None,
                repetition: Canvas2DPatternRepetition::RepeatY,
                transform: Some(AffineTransform {
                    values: [1.0, 0.0, 0.0, 1.0, 3.0, 4.0],
                }),
                smoothing_enabled: true,
            },
            &Stroke {
                thickness: 2.0,
                cap_style: CapStyle::Round,
                join_style: JoinStyle::Bevel,
                miter_limit: 10.0,
                dash_array: &[1.0, 2.0],
                dash_offset: 0.5,
            },
            &Compositing::default(),
        );
        assert_eq!(validate_canvas_2d_tape(writer.bytes()), Ok(()));
        let records = records(writer.bytes());
        let command = read_command::<Canvas2DStrokePath>(&records[0].1);
        assert!(!command.paint.pattern_has_image);
        assert_eq!(command.paint.pattern_repetition, Canvas2DPatternRepetition::RepeatY);
        assert_eq!(command.paint.pattern_transform.get().unwrap().values[4], 3.0);
        assert_eq!(command.dash_array.size, 8);
    }

    #[test]
    fn a_tape_holds_only_the_commands_of_its_kind() {
        let mut tape = Vec::new();
        let mut writer = TapeWriter::new(&mut tape);
        writer.save();
        let mut run_bytes = vec![0u8; size_of::<DisplayListCommandRun>()];
        write_run_with_zeroed_padding(
            &DisplayListCommandRun {
                offset: 0,
                size: u32::try_from(writer.bytes().len()).unwrap(),
                ..Default::default()
            },
            &mut run_bytes,
        );
        assert_eq!(
            validate_tape(writer.bytes(), &run_bytes),
            Err("Display list holds a command of the canvas 2D stream")
        );
        let mut page_records = Vec::new();
        append_record(
            &mut page_records,
            &FillRect {
                rect: IntRect::new(0, 0, 1, 1),
                color: Color(0),
                compositing_and_blending_operator: CompositingAndBlendingOperator::Normal,
                background_color_animation_effect: EffectNodeIndex::NONE,
            },
            &[],
        );
        assert_eq!(
            validate_canvas_2d_tape(&page_records),
            Err("Canvas 2D stream holds a command of a display list")
        );
    }

    #[test]
    fn a_global_alpha_outside_0_to_1_is_rejected() {
        for (global_alpha, valid) in [
            (0.0, true),
            (1.0, true),
            (-0.5, false),
            (1.5, false),
            (f32::NAN, false),
            (f32::INFINITY, false),
        ] {
            for operator in [
                CompositingAndBlendingOperator::SourceOver,
                CompositingAndBlendingOperator::Copy,
            ] {
                let mut tape = Vec::new();
                let mut writer = TapeWriter::new(&mut tape);
                writer.fill_path(
                    &triangle(),
                    &Paint::Color(Color(0xff00_0000)),
                    WindingRule::Nonzero,
                    &Compositing {
                        global_alpha,
                        compositing_and_blending_operator: operator,
                        ..Compositing::default()
                    },
                );
                let expected = if valid {
                    Ok(())
                } else {
                    Err("Canvas 2D stream command has a global alpha outside 0 to 1")
                };
                assert_eq!(validate_canvas_2d_tape(writer.bytes()), expected);
            }
        }
    }

    #[test]
    fn glyph_runs_that_do_not_split_their_glyphs_exactly_are_rejected() {
        let glyph = DisplayListGlyph {
            position: FloatPoint { x: 0.0, y: 0.0 },
            glyph_id: 1,
        };
        let run = |glyph_count| Canvas2DGlyphRun {
            font_id: FontResourceId(1),
            glyph_count,
        };
        for (runs, scale, expected) in [
            (vec![run(1), run(1)], 1.0, Ok(())),
            (vec![run(2), run(0)], 0.5, Ok(())),
            (vec![run(1)], 1.0, Err("Canvas glyph runs do not cover their glyphs")),
            (
                vec![run(2), run(1)],
                1.0,
                Err("Canvas glyph runs do not cover their glyphs"),
            ),
            (
                vec![run(u64::MAX), run(3)],
                1.0,
                Err("Canvas glyph runs do not cover their glyphs"),
            ),
            (
                vec![run(2)],
                f32::NAN,
                Err("Canvas glyph runs have a horizontal scale that is not finite"),
            ),
        ] {
            let mut tape = Vec::new();
            let mut writer = TapeWriter::new(&mut tape);
            writer.draw_glyph_runs(
                &runs,
                &[glyph, glyph],
                FloatPoint { x: 0.0, y: 0.0 },
                scale,
                &Paint::Color(Color(0xff00_0000)),
                &Compositing::default(),
            );
            assert_eq!(validate_canvas_2d_tape(writer.bytes()), expected);
        }
    }

    #[test]
    fn a_span_outside_its_payload_is_rejected() {
        let mut tape = Vec::new();
        let mut writer = TapeWriter::new(&mut tape);
        writer.clip_path(&triangle(), WindingRule::Nonzero);
        let mut tape = writer.bytes().to_vec();
        let size_offset = HEADER_SIZE
            + std::mem::offset_of!(Canvas2DClipPath, path_data)
            + std::mem::offset_of!(DisplayListDataSpan, size);
        tape[size_offset..size_offset + 4].copy_from_slice(&1000u32.to_ne_bytes());
        assert_eq!(
            validate_canvas_2d_tape(&tape),
            Err("Display list span exceeds its command payload")
        );
        let mut tape = writer.bytes().to_vec();
        tape[HEADER_SIZE + std::mem::offset_of!(Canvas2DClipPath, winding_rule)] = 7;
        assert_eq!(
            validate_canvas_2d_tape(&tape),
            Err("Display list command has an invalid enum value")
        );
    }

    #[test]
    fn pixels_that_do_not_fill_their_size_are_rejected() {
        for (pixel_count, size, valid) in [
            (4, IntSize { width: 2, height: 2 }, true),
            (3, IntSize { width: 2, height: 2 }, false),
            (5, IntSize { width: 2, height: 2 }, false),
            (0, IntSize { width: 0, height: 0 }, false),
            (4, IntSize { width: -2, height: -2 }, false),
            (
                4,
                IntSize {
                    width: i32::MAX,
                    height: i32::MAX,
                },
                false,
            ),
        ] {
            let mut tape = Vec::new();
            let mut writer = TapeWriter::new(&mut tape);
            writer.put_pixels(
                &vec![0; pixel_count * 4],
                IntPoint { x: 0, y: 0 },
                size,
                Canvas2DColorSpace::Srgb,
                false,
            );
            let expected = if valid {
                Ok(())
            } else {
                Err("Canvas 2D pixels do not fill their size")
            };
            assert_eq!(validate_canvas_2d_tape(writer.bytes()), expected);
        }
    }

    #[test]
    fn draws_that_a_later_command_overwrites_are_dropped_and_the_state_is_kept() {
        let mut tape = Vec::new();
        let mut writer = TapeWriter::new(&mut tape);
        let rect = FloatRect::new(0.0, 0.0, 1.0, 1.0);
        writer.save();
        writer.clear_canvas(Color::from_rgb(1, 2, 3));
        writer.clip_path(&triangle(), WindingRule::Nonzero);
        writer.put_image_frame(ImageFrameResourceId(1), IntPoint { x: 0, y: 0 }, false);
        writer.put_image_frame(ImageFrameResourceId(2), IntPoint { x: 0, y: 0 }, true);
        writer.restore();
        writer.clear_rect(rect, Color::from_rgb(4, 5, 6));
        let mut tape = writer.bytes().to_vec();
        drop_overwritten_draws_of_canvas_2d_tape(&mut tape);
        validate_canvas_2d_tape(&tape).unwrap();
        let types = |tape: &[u8]| -> Vec<_> { records(tape).iter().map(|record| record.0).collect() };
        assert_eq!(
            types(&tape),
            [
                DisplayListCommandType::Canvas2DSave,
                DisplayListCommandType::Canvas2DClipPath,
                DisplayListCommandType::Canvas2DPutImageFrame,
                DisplayListCommandType::Canvas2DRestore,
                DisplayListCommandType::Canvas2DClearRect,
            ]
        );
        let summary = Canvas2DTapeSummary::of(&tape);
        assert!(summary.replaces_every_pixel);
        assert_eq!(summary.image_frame_ids, [2]);
        let unchanged = tape.clone();
        drop_overwritten_draws_of_canvas_2d_tape(&mut tape);
        assert_eq!(tape, unchanged);
    }

    #[test]
    fn the_state_commands_of_a_tape_leave_out_what_the_tape_restores_or_resets() {
        let types_of_state_commands = |write: &dyn Fn(&mut TapeWriter)| -> Vec<_> {
            let mut tape = Vec::new();
            let mut writer = TapeWriter::new(&mut tape);
            write(&mut writer);
            let state_commands = state_commands_of_canvas_2d_tape(writer.bytes());
            validate_canvas_2d_tape(&state_commands).unwrap();
            records(&state_commands).iter().map(|record| record.0).collect()
        };
        let save_clip_and_draw = |writer: &mut TapeWriter| {
            writer.save();
            writer.clip_path(&triangle(), WindingRule::Nonzero);
            writer.clear_rect(FloatRect::new(0.0, 0.0, 1.0, 1.0), Color(0));
        };
        assert_eq!(
            types_of_state_commands(&|writer| {
                writer.restore();
                writer.set_transform(AffineTransform::identity());
                save_clip_and_draw(writer);
                save_clip_and_draw(writer);
                writer.restore();
                writer.restore();
                save_clip_and_draw(writer);
            }),
            [
                DisplayListCommandType::Canvas2DRestore,
                DisplayListCommandType::Canvas2DSetTransform,
                DisplayListCommandType::Canvas2DSave,
                DisplayListCommandType::Canvas2DClipPath,
            ]
        );
        assert_eq!(
            types_of_state_commands(&|writer| {
                save_clip_and_draw(writer);
                writer.reset();
                writer.restore();
            }),
            [
                DisplayListCommandType::Canvas2DReset,
                DisplayListCommandType::Canvas2DRestore,
            ]
        );
    }
}
