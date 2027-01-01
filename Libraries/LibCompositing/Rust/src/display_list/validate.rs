/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Checks a display list tape that comes from another process before anything reads it. A tape that passes has
//! well formed records, valid enum and bool bytes, and spans inside their payloads, so the typed reads that replay,
//! damage and the player make of it are sound. The tape of a page and that of a 2D canvas each hold only the
//! commands of their own kind.

use super::builder::{COMMAND_ALIGNMENT, HEADER_SIZE, bounding_rect_computed_from_payload, read_command};
use super::commands::*;
use libgfx_rust::filter::Filter;
use libgfx_rust::{Color, IntRect};
use std::mem::{align_of, size_of};
use zerocopy::{ConvertError, TryFromBytes};

pub type ValidationError = &'static str;

const RUN_SIZE: usize = size_of::<DisplayListCommandRun>();

// Reads the struct that `bytes` start with, unless one of its bools or enums has an invalid value.
fn read<T: TryFromBytes>(bytes: &[u8], error_if_too_short: ValidationError) -> Result<T, ValidationError> {
    match T::try_read_from_prefix(bytes) {
        Ok((value, _)) => Ok(value),
        Err(ConvertError::Size(_)) => Err(error_if_too_short),
        Err(_) => Err("Display list holds an invalid bool or enum value"),
    }
}

// The bytes of one command payload, which spans are relative to the start of.
#[derive(Clone, Copy)]
struct Payload<'a> {
    bytes: &'a [u8],
}

impl<'a> Payload<'a> {
    // The bytes of a span, which must lie inside the payload.
    fn span(self, span: DisplayListDataSpan) -> Result<&'a [u8], ValidationError> {
        let start = span.offset as usize;
        start
            .checked_add(span.size as usize)
            .and_then(|end| self.bytes.get(start..end))
            .ok_or("Display list span exceeds its command payload")
    }

    // A span that is empty or holds a serialized filter graph, which the player builds without checking it. Decoding
    // refuses a malformed filter, or one nested too deeply. A filter may draw the images of its feImage primitives: The
    // player takes them from the frames that came with the commands, and draws any other as nothing.
    fn filter(self, span: DisplayListDataSpan) -> Result<(), ValidationError> {
        let bytes = self.span(span)?;
        if !bytes.is_empty() && Filter::deserialize(bytes).is_none() {
            return Err("Display list command has a malformed filter");
        }
        Ok(())
    }

    // The number of values in a span of `T`, which the player reads in place.
    fn array_length<T>(self, span: DisplayListDataSpan) -> Result<usize, ValidationError> {
        let size = self.span(span)?.len();
        if !size.is_multiple_of(size_of::<T>()) || !(span.offset as usize).is_multiple_of(align_of::<T>()) {
            return Err("Display list array span is not a whole number of aligned values");
        }
        Ok(size / size_of::<T>())
    }
}

// Collects the nested record spans of one payload, which must not overlap each other, the command struct or the
// tail entries. Each nested byte then belongs to one record stream, and checking every stream stays linear.
struct NestedSpans<'a> {
    payload: Payload<'a>,
    struct_size: usize,
    entries_offset: usize,
    spans: Vec<(usize, usize)>,
}

impl NestedSpans<'_> {
    fn add(&mut self, span: DisplayListDataSpan) -> Result<(), ValidationError> {
        let (start, size) = (span.offset as usize, self.payload.span(span)?.len());
        if size == 0 {
            return Ok(());
        }
        if !start.is_multiple_of(COMMAND_ALIGNMENT) || !size.is_multiple_of(COMMAND_ALIGNMENT) {
            return Err("Nested display list records are not aligned");
        }
        if start < self.struct_size || start + size > self.entries_offset {
            return Err("Nested display list records overlap their command");
        }
        if self
            .spans
            .iter()
            .any(|&(other_start, other_size)| start < other_start + other_size && other_start < start + size)
        {
            return Err("Nested display list records overlap each other");
        }
        self.spans.push((start, size));
        Ok(())
    }
}

fn validate_shadow_blur_radius(radius: f32) -> Result<(), ValidationError> {
    if !radius.is_finite() || radius < 0.0 {
        return Err("Shadow blur radius must be finite and nonnegative");
    }
    Ok(())
}

fn validate_color_stops(
    payload: Payload,
    color_stops: DisplayListGradientColorStops,
    must_have_stops: bool,
) -> Result<(), ValidationError> {
    let colors = payload.array_length::<Color>(color_stops.colors)?;
    let positions = payload.array_length::<f32>(color_stops.positions)?;
    if colors != positions {
        return Err("Display list gradient has a different number of colors and positions");
    }
    let unclamped_colors = payload.array_length::<UnclampedColor>(color_stops.unclamped_colors)?;
    if unclamped_colors != 0 && unclamped_colors != colors {
        return Err("Display list gradient has a different number of colors and unclamped colors");
    }
    if must_have_stops && colors == 0 {
        return Err("Display list gradient has no color stops");
    }
    Ok(())
}

fn validate_path_paint(payload: Payload, paint: PathPaint, nested: &mut NestedSpans) -> Result<(), ValidationError> {
    const MALFORMED: ValidationError = "Display list path has a malformed gradient or pattern";

    let style = payload.span(paint.style)?;
    match paint.kind {
        PathPaintKind::Color => style.is_empty().then_some(()).ok_or(MALFORMED),
        PathPaintKind::LinearGradient | PathPaintKind::RadialGradient => {
            let gradient = PathGradient::try_read_from_bytes(style).map_err(|_| MALFORMED)?;
            validate_color_stops(payload, gradient.color_stops, false)
        }
        PathPaintKind::Pattern => {
            let pattern = PathPattern::try_read_from_bytes(style).map_err(|_| MALFORMED)?;
            nested.add(pattern.tile)
        }
    }
}

// The runs must split the glyphs exactly, since the player hands each run the glyphs that follow the previous run.
fn validate_canvas_2d_glyph_runs(payload: Payload, command: &Canvas2DDrawGlyphRuns) -> Result<(), ValidationError> {
    const MISMATCH: ValidationError = "Canvas glyph runs do not cover their glyphs";

    payload.array_length::<Canvas2DGlyphRun>(command.runs)?;
    let mut remaining_glyphs = payload.array_length::<DisplayListGlyph>(command.glyphs)? as u64;
    for run in payload
        .span(command.runs)?
        .as_chunks::<{ size_of::<Canvas2DGlyphRun>() }>()
        .0
    {
        let run = read_command::<Canvas2DGlyphRun>(run);
        remaining_glyphs = remaining_glyphs.checked_sub(run.glyph_count).ok_or(MISMATCH)?;
    }
    if remaining_glyphs != 0 {
        return Err(MISMATCH);
    }
    if !command.horizontal_scale.is_finite() {
        return Err("Canvas glyph runs have a horizontal scale that is not finite");
    }
    Ok(())
}

fn validate_canvas_2d_global_alpha(global_alpha: f32) -> Result<(), ValidationError> {
    if !(0.0..=1.0).contains(&global_alpha) {
        return Err("Canvas 2D stream command has a global alpha outside 0 to 1");
    }
    Ok(())
}

fn validate_canvas_2d_compositing(payload: Payload, compositing: Canvas2DCompositing) -> Result<(), ValidationError> {
    payload.filter(compositing.filter)?;
    validate_canvas_2d_global_alpha(compositing.global_alpha)?;
    let shadow = compositing.shadow;
    if !shadow.offset_x.is_finite() || !shadow.offset_y.is_finite() || !(shadow.blur.is_finite() && shadow.blur >= 0.0)
    {
        return Err("Canvas 2D stream command has a shadow with an offset or blur that is not finite or is negative");
    }
    Ok(())
}

// Checks that `bytes` start with a valid struct of a command, and returns its size.
fn validate_command_struct(command_type: DisplayListCommandType, bytes: &[u8]) -> Result<usize, ValidationError> {
    struct ValidateStruct<'a>(&'a [u8]);
    impl CommandStructVisitor for ValidateStruct<'_> {
        type Output = Result<usize, ValidationError>;
        fn visit<C: DisplayListCommand>(self) -> Self::Output {
            read::<C>(self.0, "Display list command payload is too small for its command")?;
            Ok(size_of::<C>())
        }
    }
    visit_command_struct(command_type, ValidateStruct(bytes))
}

// Checks what the fields of the valid command struct at the start of `payload` say.
fn validate_command_fields(
    command_type: DisplayListCommandType,
    payload: Payload,
    nested: &mut NestedSpans,
) -> Result<(), ValidationError> {
    use DisplayListCommandType as T;
    let p = payload;
    match command_type {
        T::DrawGlyphRun => {
            let command = read_command::<DrawGlyphRun>(p.bytes);
            if !command.stroke_width.is_finite() || command.stroke_width < 0.0 {
                return Err("Glyph run stroke width must be finite and nonnegative");
            }
            p.array_length::<DisplayListGlyph>(command.glyphs)?;
            if !command.horizontal_scale.is_finite() {
                return Err("Glyph run horizontal scale must be finite");
            }
        }
        T::DrawRepeatedTile => nested.add(read_command::<DrawRepeatedTile>(p.bytes).tile)?,
        T::PaintLinearGradient => {
            validate_color_stops(p, read_command::<PaintLinearGradient>(p.bytes).color_stops, true)?;
        }
        T::PaintRadialGradient => {
            validate_color_stops(p, read_command::<PaintRadialGradient>(p.bytes).color_stops, true)?;
        }
        T::PaintConicGradient => {
            validate_color_stops(p, read_command::<PaintConicGradient>(p.bytes).color_stops, true)?;
        }
        T::PaintTextShadow => {
            let command = read_command::<PaintTextShadow>(p.bytes);
            p.array_length::<DisplayListGlyph>(command.glyphs)?;
            p.array_length::<TextShadowLayer>(command.layers)?;
            for layer in p
                .span(command.layers)?
                .as_chunks::<{ size_of::<TextShadowLayer>() }>()
                .0
            {
                validate_shadow_blur_radius(read_command::<TextShadowLayer>(layer).blur_radius)?;
            }
            if !command.horizontal_scale.is_finite() {
                return Err("Text shadow horizontal scale must be finite");
            }
        }
        T::PaintOuterBoxShadow => {
            validate_shadow_blur_radius(read_command::<PaintOuterBoxShadow>(p.bytes).blur_radius)?;
        }
        T::PaintInnerBoxShadow => {
            validate_shadow_blur_radius(read_command::<PaintInnerBoxShadow>(p.bytes).blur_radius)?;
        }
        T::PaintPathBoxShadow => {
            let command = read_command::<PaintPathBoxShadow>(p.bytes);
            validate_shadow_blur_radius(command.blur_radius)?;
            p.span(command.shape_path_data)?;
            p.span(command.spread_shadow_shape_path_data)?;
        }
        T::FillPath => {
            let command = read_command::<FillPath>(p.bytes);
            p.span(command.path_data)?;
            validate_path_paint(p, command.paint, nested)?;
        }
        T::StrokePath => {
            let command = read_command::<StrokePath>(p.bytes);
            p.array_length::<f32>(command.dash_array)?;
            p.span(command.path_data)?;
            validate_path_paint(p, command.paint, nested)?;
        }
        T::DrawIsolatedGroup => {
            let command = read_command::<DrawIsolatedGroup>(p.bytes);
            nested.add(command.content)?;
            nested.add(command.mask)?;
            p.filter(command.filter)?;
        }
        T::DeclareMaskContent => nested.add(read_command::<DeclareMaskContent>(p.bytes).content)?,
        T::PaintVectorImage => nested.add(read_command::<PaintVectorImage>(p.bytes).records)?,
        T::Canvas2DSolidFillPath => {
            let command = read_command::<Canvas2DSolidFillPath>(p.bytes);
            p.span(command.path_data)?;
            validate_canvas_2d_global_alpha(command.global_alpha)?;
        }
        T::Canvas2DFillPath => {
            let command = read_command::<Canvas2DFillPath>(p.bytes);
            p.span(command.path_data)?;
            validate_color_stops(p, command.paint.color_stops, false)?;
            validate_canvas_2d_compositing(p, command.compositing)?;
        }
        T::Canvas2DSolidStrokePath => {
            let command = read_command::<Canvas2DSolidStrokePath>(p.bytes);
            p.span(command.path_data)?;
            validate_canvas_2d_global_alpha(command.global_alpha)?;
        }
        T::Canvas2DStrokePath => {
            let command = read_command::<Canvas2DStrokePath>(p.bytes);
            p.span(command.path_data)?;
            validate_color_stops(p, command.paint.color_stops, false)?;
            p.array_length::<f32>(command.dash_array)?;
            validate_canvas_2d_compositing(p, command.compositing)?;
        }
        T::Canvas2DDrawGlyphRuns => {
            let command = read_command::<Canvas2DDrawGlyphRuns>(p.bytes);
            validate_canvas_2d_glyph_runs(p, &command)?;
            validate_color_stops(p, command.paint.color_stops, false)?;
            validate_canvas_2d_compositing(p, command.compositing)?;
        }
        T::Canvas2DDrawImageFrame => {
            validate_canvas_2d_compositing(p, read_command::<Canvas2DDrawImageFrame>(p.bytes).compositing)?;
        }
        T::Canvas2DDrawCanvas => {
            validate_canvas_2d_compositing(p, read_command::<Canvas2DDrawCanvas>(p.bytes).compositing)?;
        }
        T::Canvas2DDrawVideoFrame => {
            validate_canvas_2d_compositing(p, read_command::<Canvas2DDrawVideoFrame>(p.bytes).compositing)?;
        }
        T::Canvas2DClipPath => {
            p.span(read_command::<Canvas2DClipPath>(p.bytes).path_data)?;
        }
        T::Canvas2DPutPixels => {
            let command = read_command::<Canvas2DPutPixels>(p.bytes);
            let (width, height) = (command.size.width, command.size.height);
            let pixels_size = i64::from(width)
                .checked_mul(i64::from(height))
                .and_then(|area| area.checked_mul(4))
                .and_then(|pixels_size| usize::try_from(pixels_size).ok());
            if width <= 0 || height <= 0 || pixels_size != Some(p.span(command.pixels)?.len()) {
                return Err("Canvas 2D pixels do not fill their size");
            }
        }
        T::FillRect
        | T::PaintCaret
        | T::DrawScaledDecodedImageFrame
        | T::DrawRepeatedDecodedImageFrame
        | T::DrawTiledDecodedImageFrame
        | T::DrawCompositedContext
        | T::DrawCanvas
        | T::DrawVideoFrame
        | T::FillRectWithRoundedCorners
        | T::FillRoundedRectRing
        | T::DrawEllipse
        | T::DrawLine
        | T::DrawRect
        | T::BackdropFilterRegion
        | T::CompositorWheelHitTestTarget
        | T::CompositorWheelHitTestTargetWithCornerRadii
        | T::CompositorMainThreadWheelEventRegion
        | T::CompositorBlockingWheelEventRegion
        | T::CompositorNestedContextWheelRegion
        | T::CompositorScrollbar
        | T::PaintScrollBar
        | T::Canvas2DClearRect
        | T::Canvas2DSetTransform
        | T::Canvas2DSave
        | T::Canvas2DRestore
        | T::Canvas2DReset
        | T::Canvas2DClearCanvas
        | T::Canvas2DPutImageFrame => {}
    }
    Ok(())
}

// What a run says about its records, recomputed from their payloads by the rules the builder summarizes them with.
#[derive(Default)]
struct RunSummary {
    ink_bounds: IntRect,
    has_compositor_metadata: bool,
    record_count: usize,
    holds_a_record_that_is_alone_in_its_run: bool,
}

impl RunSummary {
    fn note(&mut self, header: &DisplayListCommandHeader, payload: &[u8]) {
        self.record_count += 1;
        self.holds_a_record_that_is_alone_in_its_run |= header.command_type.is_alone_in_its_run();
        if header.command_type.is_compositor_metadata() {
            self.has_compositor_metadata = true;
        } else {
            self.ink_bounds = self
                .ink_bounds
                .united(bounding_rect_computed_from_payload(header, payload).unwrap_or_default());
        }
    }

    fn matches(&self, run: &DisplayListCommandRun) -> bool {
        // Merging runs can leave a different empty rect than one walk over the records does; any empty rect
        // means the same thing.
        let ink_bounds_match =
            self.ink_bounds == run.ink_bounds || (self.ink_bounds.is_empty() && run.ink_bounds.is_empty());
        ink_bounds_match && self.has_compositor_metadata == run.has_compositor_metadata
    }
}

// The kind of tape whose records are checked, which decides the commands they may hold.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TapeKind {
    DisplayList,
    RecordsNestedInDisplayListRecord,
    Canvas2D,
}

fn validate_header_bytes(bytes: &[u8], kind: TapeKind) -> Result<DisplayListCommandHeader, ValidationError> {
    let header = read::<DisplayListCommandHeader>(bytes, "Display list ends inside a command header")?;
    match kind {
        TapeKind::DisplayList | TapeKind::RecordsNestedInDisplayListRecord => {
            if header.command_type.is_canvas_2d() {
                return Err("Display list holds a command of the canvas 2D stream");
            }
            // Tile keys and caret blinks find carets and scroll bars only among top-level records.
            if kind == TapeKind::RecordsNestedInDisplayListRecord
                && matches!(
                    header.command_type,
                    DisplayListCommandType::PaintCaret | DisplayListCommandType::PaintScrollBar
                )
            {
                return Err("Display list holds a caret or scroll bar inside another record");
            }
        }
        TapeKind::Canvas2D => {
            if !header.command_type.is_canvas_2d() {
                return Err("Canvas 2D stream holds a command of a display list");
            }
            // A canvas draws its commands one by one under its state.
            if header.inline_clip_count != 0 || header.has_inline_transform {
                return Err("Canvas 2D stream command has inline clips or an inline transform");
            }
        }
    }
    Ok(header)
}

// Checks one stream of records, and pushes the nested record streams its commands hold onto `pending`.
fn validate_records<'a>(
    records: &'a [u8],
    kind: TapeKind,
    pending: &mut Vec<&'a [u8]>,
    mut summary: Option<&mut RunSummary>,
) -> Result<(), ValidationError> {
    let mut offset = 0;
    while offset < records.len() {
        let header = validate_header_bytes(&records[offset..], kind)?;
        let payload_size = header.payload_size as usize;
        let payload_start = offset + HEADER_SIZE;
        if !payload_size.is_multiple_of(COMMAND_ALIGNMENT) || payload_size > records.len() - payload_start {
            return Err("Display list command record does not fit its stream");
        }
        let payload = Payload {
            bytes: &records[payload_start..payload_start + payload_size],
        };
        let entries_size = usize::from(header.inline_clip_count) * INLINE_CLIP_ENTRY_SIZE
            + if header.has_inline_transform {
                INLINE_TRANSFORM_ENTRY_SIZE
            } else {
                0
            };
        let entries_offset = payload_size
            .checked_sub(entries_size)
            .ok_or("Display list command payload is too small for its tail entries")?;
        let struct_size = validate_command_struct(header.command_type, &payload.bytes[..entries_offset])?;
        if !entries_offset.is_multiple_of(COMMAND_ALIGNMENT) {
            return Err("Display list command tail entries are not aligned");
        }
        let mut nested = NestedSpans {
            payload,
            struct_size,
            entries_offset,
            spans: Vec::new(),
        };
        validate_command_fields(header.command_type, payload, &mut nested)?;
        let clips_offset = entries_offset
            + if header.has_inline_transform {
                INLINE_TRANSFORM_ENTRY_SIZE
            } else {
                0
            };
        for index in 0..usize::from(header.inline_clip_count) {
            let clip = &payload.bytes[clips_offset + index * INLINE_CLIP_ENTRY_SIZE..];
            let clip = read::<DisplayListInlineClip>(clip, "Display list ends inside an inline clip")?;
            payload.span(clip.path_data)?;
        }
        for (start, size) in nested.spans {
            pending.push(&payload.bytes[start..start + size]);
        }
        if let Some(summary) = summary.as_deref_mut() {
            summary.note(&header, payload.bytes);
        }
        offset = payload_start + payload_size;
    }
    Ok(())
}

/// Checks a tape and the raw bytes of its run table. Runs must start at zero, follow each other without gaps, stay
/// aligned, end at the tape's end, and summarize their records the way the builder does. Returns the runs.
pub fn validate_tape(tape: &[u8], run_bytes: &[u8]) -> Result<Vec<DisplayListCommandRun>, ValidationError> {
    if !tape.len().is_multiple_of(COMMAND_ALIGNMENT) || u32::try_from(tape.len()).is_err() {
        return Err("Display list tape has an invalid size");
    }
    if !run_bytes.len().is_multiple_of(RUN_SIZE) {
        return Err("Display list run table has an invalid size");
    }
    let mut runs = Vec::with_capacity(run_bytes.len() / RUN_SIZE);
    let mut pending = Vec::new();
    let mut next_offset = 0;
    for run_record in run_bytes.as_chunks::<RUN_SIZE>().0 {
        let run = read::<DisplayListCommandRun>(run_record, "Display list run table ends inside a run")?;
        let size = run.size as usize;
        if run.offset as usize != next_offset || size == 0 || !size.is_multiple_of(COMMAND_ALIGNMENT) {
            return Err("Display list command runs do not cover the tape");
        }
        if size > tape.len() - next_offset {
            return Err("Display list command runs exceed the tape");
        }
        let mut summary = RunSummary::default();
        validate_records(
            &tape[next_offset..next_offset + size],
            TapeKind::DisplayList,
            &mut pending,
            Some(&mut summary),
        )?;
        while let Some(records) = pending.pop() {
            validate_records(records, TapeKind::RecordsNestedInDisplayListRecord, &mut pending, None)?;
        }
        if !summary.matches(&run) {
            return Err("Display list command run summary disagrees with its records");
        }
        if summary.holds_a_record_that_is_alone_in_its_run && summary.record_count != 1 {
            return Err("Display list command run holds a record that is alone in its run with other records");
        }
        next_offset += size;
        runs.push(run);
    }
    if next_offset != tape.len() {
        return Err("Display list command runs do not cover the tape");
    }
    Ok(runs)
}

/// Checks the tape of a segment of the canvas 2D stream, which is a run of records with no run table, each a command
/// of the canvas 2D stream that holds no nested records.
pub fn validate_canvas_2d_tape(tape: &[u8]) -> Result<(), ValidationError> {
    if !tape.len().is_multiple_of(COMMAND_ALIGNMENT) || u32::try_from(tape.len()).is_err() {
        return Err("Canvas 2D stream tape has an invalid size");
    }
    let mut pending = Vec::new();
    validate_records(tape, TapeKind::Canvas2D, &mut pending, None)?;
    debug_assert!(
        pending.is_empty(),
        "no command of the canvas 2D stream holds nested records"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::display_list::builder::DisplayListBuilder;
    use crate::display_list::test_fixtures::{caret, fill, scroll_bar};
    use libgfx_rust::{CompositingAndBlendingOperator, GlyphRunOrientation, MaskKind};
    use std::mem::offset_of;
    use zerocopy::IntoBytes;

    fn fill_rect() -> FillRect {
        fill(IntRect::new(0, 0, 10, 10), Color::default())
    }

    fn run_table_bytes(runs: &[DisplayListCommandRun]) -> Vec<u8> {
        runs.as_bytes().to_vec()
    }

    // A list from another process can hold records whose rects, clips and shadows reach past where coordinates fit.
    #[test]
    fn records_reaching_past_where_coordinates_fit_validate_with_bounds_whose_edges_fit() {
        use crate::display_list::builder::PendingInlineClip;
        use crate::display_list::commands::PaintOuterBoxShadow;
        use libgfx_rust::{CornerRadii, FloatRect};
        let mut builder = DisplayListBuilder::new();
        let fill_past_the_right_edge = FillRect {
            rect: IntRect::new(2_147_483_000, 0, 1000, 10),
            ..fill_rect()
        };
        builder.append(&fill_past_the_right_edge, &[], ContextRef::default());
        builder.append(&fill_past_the_right_edge, &[], ContextRef::default());
        builder.append_with_inline_clips(
            &fill_rect(),
            &[],
            ContextRef::default(),
            &[PendingInlineClip::intersecting_float_rect(FloatRect::new(
                2.0e9, 0.0, 2.0e8, 10.0,
            ))],
        );
        builder.append(
            &PaintOuterBoxShadow {
                color: Color::default(),
                blur_radius: i32::MAX as f32,
                device_content_rect: IntRect::new(0, 0, 10, 10),
                content_corner_radii: CornerRadii::default(),
                shadow_rect: IntRect::new(0, 0, 10, 10),
                shadow_corner_radii: CornerRadii::default(),
            },
            &[],
            ContextRef::default(),
        );
        let recorded = builder.finish();
        assert!(validate_tape(&recorded.bytes, &run_table_bytes(&recorded.command_runs)).is_ok());
        let edge_fits = |near: i32, length: i32| i32::try_from(i64::from(near) + i64::from(length)).is_ok();
        assert!(recorded.command_runs.iter().all(|run| {
            edge_fits(run.ink_bounds.x, run.ink_bounds.width) && edge_fits(run.ink_bounds.y, run.ink_bounds.height)
        }));
        // The blur of the shadow reaches as far as bounds do.
        assert!(
            recorded.command_runs[0]
                .ink_bounds
                .contains_rect(IntRect::new(0, 0, 10, 10))
        );
    }

    #[test]
    fn run_ink_bounds_are_checked_against_the_payloads_of_their_records() {
        let mut builder = DisplayListBuilder::new();
        builder.append(&fill_rect(), &[], ContextRef::default());
        let recorded = builder.finish();
        let run_bytes = run_table_bytes(&recorded.command_runs);
        assert!(validate_tape(&recorded.bytes, &run_bytes).is_ok());

        let mut widened_tape = recorded.bytes.clone();
        let width_offset = HEADER_SIZE + offset_of!(FillRect, rect) + offset_of!(IntRect, width);
        widened_tape[width_offset..width_offset + 4].copy_from_slice(&20i32.to_ne_bytes());
        assert_eq!(
            validate_tape(&widened_tape, &run_bytes),
            Err("Display list command run summary disagrees with its records")
        );

        let widened_runs = [DisplayListCommandRun {
            ink_bounds: IntRect::new(0, 0, 20, 10),
            ..recorded.command_runs[0]
        }];
        assert!(validate_tape(&widened_tape, &run_table_bytes(&widened_runs)).is_ok());
    }

    #[test]
    fn an_isolated_group_with_a_filter_that_the_player_cannot_build_is_rejected() {
        let validate = |filter: &[u8]| {
            let mut builder = DisplayListBuilder::new();
            let mut group = builder.begin_group::<DrawIsolatedGroup>(Vec::new());
            builder.append(&fill_rect(), &[], ContextRef::default());
            let filter = builder.append_group_inline_data(&mut group, filter);
            let content = builder.group_content_span(&group);
            builder.finish_group(
                group,
                &DrawIsolatedGroup {
                    clip_rect: IntRect::new(0, 0, 10, 10).to_float(),
                    content,
                    mask: DisplayListDataSpan::default(),
                    filter,
                    opacity: 1.0,
                    compositing_and_blending_operator: CompositingAndBlendingOperator::Normal,
                    mask_kind: MaskKind::Alpha,
                },
                ContextRef::default(),
            );
            let recorded = builder.finish();
            validate_tape(&recorded.bytes, &run_table_bytes(&recorded.command_runs)).map(|_| ())
        };
        let blur = Filter::blur(2.0, 2.0, None).serialize();
        assert_eq!(validate(&blur), Ok(()));
        assert_eq!(validate(&[]), Ok(()));
        assert_eq!(
            validate(&blur[..blur.len() - 1]),
            Err("Display list command has a malformed filter")
        );
    }

    #[test]
    fn shadow_blur_radii_must_be_finite_and_nonnegative() {
        use libgfx_rust::CornerRadii;

        fn check(command: &impl DisplayListCommand, data: &[u8], expected: Result<(), ValidationError>) {
            let mut builder = DisplayListBuilder::new();
            builder.append(command, data, ContextRef::default());
            let recorded = builder.finish();
            let runs = run_table_bytes(&recorded.command_runs);
            assert_eq!(validate_tape(&recorded.bytes, &runs).map(|_| ()), expected);
        }

        let invalid = Err("Shadow blur radius must be finite and nonnegative");
        for (blur_radius, expected) in [
            (0.0_f32, Ok(())),
            (0.5, Ok(())),
            (f32::NAN, invalid),
            (f32::INFINITY, invalid),
            (f32::NEG_INFINITY, invalid),
            (-0.25, invalid),
        ] {
            let rect = IntRect::new(0, 0, 10, 10);
            check(
                &PaintOuterBoxShadow {
                    color: Color::default(),
                    blur_radius,
                    device_content_rect: rect,
                    content_corner_radii: CornerRadii::default(),
                    shadow_rect: rect,
                    shadow_corner_radii: CornerRadii::default(),
                },
                &[],
                expected,
            );
            check(
                &PaintInnerBoxShadow {
                    color: Color::default(),
                    blur_radius,
                    device_content_rect: rect,
                    content_corner_radii: CornerRadii::default(),
                    outer_shadow_rect: rect,
                    inner_shadow_rect: rect,
                    inner_shadow_corner_radii: CornerRadii::default(),
                },
                &[],
                expected,
            );
            check(
                &PaintPathBoxShadow {
                    color: Color::default(),
                    blur_radius,
                    spread_distance: 0.0,
                    offset: Default::default(),
                    shape_path_bounding_rect: rect.to_float(),
                    shape_path_data: DisplayListDataSpan::default(),
                    spread_shadow_shape_path_data: DisplayListDataSpan::default(),
                    inner: false,
                },
                &[],
                expected,
            );
            let mut layers = [0; size_of::<[TextShadowLayer; 2]>()];
            let start = size_of::<TextShadowLayer>() + offset_of!(TextShadowLayer, blur_radius);
            layers[start..start + 4].copy_from_slice(&blur_radius.to_ne_bytes());
            check(
                &PaintTextShadow {
                    font_id: FontResourceId(1),
                    glyphs: DisplayListDataSpan::default(),
                    layers: DisplayListDataSpan {
                        offset: size_of::<PaintTextShadow>() as u32,
                        size: layers.len() as u32,
                    },
                    shadows_bounding_rect: rect,
                    rect,
                    translation: Default::default(),
                    scale: 1.0,
                    horizontal_scale: 1.0,
                    orientation: GlyphRunOrientation::Horizontal,
                    font_smoothing: FontSmoothing::Auto,
                },
                &layers,
                expected,
            );
        }
    }

    #[test]
    fn each_bool_of_a_compositor_scrollbar_is_checked() {
        let mut builder = DisplayListBuilder::new();
        builder.append(
            &CompositorScrollbar {
                scroll_node_index: SpatialNodeIndex(1),
                thumb_rect: IntRect::new(90, 0, 10, 25),
                track_rect: IntRect::new(90, 0, 10, 100),
                expanded_gutter_rect: IntRect::new(86, 0, 14, 100),
                expanded_thumb_rect: IntRect::new(88, 0, 12, 25),
                scroll_size: 0.25,
                expanded_scroll_size: 0.25,
                min_scroll_offset: 0.0,
                max_scroll_offset: 300.0,
                vertical: true,
                ignores_pointer_input: false,
            },
            &[],
            ContextRef::default(),
        );
        let recorded = builder.finish();
        let run_bytes = run_table_bytes(&recorded.command_runs);
        assert!(validate_tape(&recorded.bytes, &run_bytes).is_ok());
        for offset in [
            offset_of!(CompositorScrollbar, vertical),
            offset_of!(CompositorScrollbar, ignores_pointer_input),
        ] {
            let mut tape = recorded.bytes.clone();
            tape[HEADER_SIZE + offset] = 2;
            assert_eq!(
                validate_tape(&tape, &run_bytes),
                Err("Display list holds an invalid bool or enum value")
            );
        }
    }

    #[test]
    fn a_caret_or_scroll_bar_is_refused_inside_another_record() {
        let caret = caret(IntRect::new(0, 0, 1, 10));
        let scroll_bar = scroll_bar(SpatialNodeIndex(1), IntRect::new(90, 0, 10, 100));
        let validate = |builder: DisplayListBuilder| {
            let recorded = builder.finish();
            validate_tape(&recorded.bytes, &run_table_bytes(&recorded.command_runs))
        };

        let mut top_level = DisplayListBuilder::new();
        top_level.append(&caret, &[], ContextRef::default());
        top_level.append(&scroll_bar, &[], ContextRef::default());
        assert!(validate(top_level).is_ok());

        let mut caret_in_group = DisplayListBuilder::new();
        let group = caret_in_group.begin_group::<DrawIsolatedGroup>(Vec::new());
        caret_in_group.append(&caret, &[], ContextRef::default());
        let content = caret_in_group.group_content_span(&group);
        caret_in_group.finish_group(
            group,
            &DrawIsolatedGroup {
                clip_rect: IntRect::new(0, 0, 10, 10).to_float(),
                content,
                mask: DisplayListDataSpan::default(),
                filter: DisplayListDataSpan::default(),
                opacity: 1.0,
                compositing_and_blending_operator: CompositingAndBlendingOperator::Normal,
                mask_kind: MaskKind::Alpha,
            },
            ContextRef::default(),
        );
        assert_eq!(
            validate(caret_in_group),
            Err("Display list holds a caret or scroll bar inside another record")
        );

        let mut scroll_bar_in_mask_content = DisplayListBuilder::new();
        let declaration = scroll_bar_in_mask_content.begin_group::<DeclareMaskContent>(Vec::new());
        scroll_bar_in_mask_content.append(&scroll_bar, &[], ContextRef::default());
        let content = scroll_bar_in_mask_content.group_content_span(&declaration);
        scroll_bar_in_mask_content.finish_group(
            declaration,
            &DeclareMaskContent {
                rect: IntRect::new(0, 0, 100, 100),
                effect: EffectNodeIndex(1),
                content,
            },
            ContextRef::default(),
        );
        assert_eq!(
            validate(scroll_bar_in_mask_content),
            Err("Display list holds a caret or scroll bar inside another record")
        );
    }
}
