/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The recorder of a 2D canvas, which writes a record for each command of the canvas and hands it, with the fonts, the
//! image frames and the video frames that it names, to the stream that WebContent shares between its canvases.

use super::canvas_2d::{Compositing, Paint, Stroke, TapeWriter};
use super::commands::*;
use crate::ipc_types::Web_Bindings_PredefinedColorSpace;
use libgfx_rust::path::Path;
use libgfx_rust::{
    AffineTransform, Color, FloatPoint, FloatRect, IntPoint, IntRect, IntSize, ScalingMode, WindingRule,
};
use libipc_rust::wire::{Decode, Encode};

/// What the shared stream holds for every canvas and has not sent to the Compositor yet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PendingBatch {
    pub command_count: usize,
    pub tape_size: usize,
    pub image_frame_count: usize,
}

impl PendingBatch {
    pub const MAX_COMMAND_COUNT: usize = 1024;
    pub const MAX_TAPE_SIZE: usize = 512 * 1024;
    /// An IPC attachment carries the bitmap of each image frame, so there can only be few of them.
    pub const MAX_IMAGE_FRAME_COUNT: usize = 64;

    fn is_full(self) -> bool {
        self.command_count >= Self::MAX_COMMAND_COUNT
            || self.tape_size >= Self::MAX_TAPE_SIZE
            || self.image_frame_count >= Self::MAX_IMAGE_FRAME_COUNT
    }
}

// The values of Gfx::AlphaType.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[repr(u8)]
pub enum AlphaType {
    Premultiplied,
    Unpremultiplied,
}

pub use super::commands::Canvas2DColorSpace as ColorSpace;

pub const MAX_CANVAS_AREA: i64 = 16384 * 16384;

/// The most bytes of pixels that a putImageData() write carries in its record, rather than in a frame of its own. A
/// frame is shared memory, which the Compositor holds a file descriptor for until it plays the write, so a script that
/// writes many small images in a loop would otherwise run it out of descriptors.
pub const LARGEST_INLINE_PUT_PIXELS_SIZE: usize = 16 * 1024;

pub fn is_valid_canvas_2d_size(size: IntSize) -> bool {
    size.width > 0 && size.height > 0 && i64::from(size.width) * i64::from(size.height) <= MAX_CANVAS_AREA
}

impl From<ColorSpace> for Web_Bindings_PredefinedColorSpace {
    fn from(color_space: ColorSpace) -> Self {
        match color_space {
            ColorSpace::Srgb => Self::Srgb,
            ColorSpace::SrgbLinear => Self::SrgbLinear,
            ColorSpace::DisplayP3 => Self::DisplayP3,
            ColorSpace::DisplayP3Linear => Self::DisplayP3Linear,
        }
    }
}

/// The context of a canvas in the Compositor, and the stream that the commands of every canvas of WebContent share.
/// In the product that is the CompositorTransport of Libraries/LibWeb/Bindings/Rust/src/canvas_2d/host.rs.
pub trait Transport {
    /// A `libgfx_rust::font::FontHandle`.
    type Font: ?Sized;
    /// A Gfx::DecodedImageFrame.
    type ImageFrame;
    /// A `VideoFrameHold`.
    type VideoFrameHold: ?Sized;

    fn create_context(&self, size: IntSize, alpha: bool, will_read_frequently: bool, color_space: ColorSpace) -> bool;
    fn canvas_id(&self) -> Option<CanvasId>;
    fn destroy_context(&self);

    /// Has `write` append one record for the canvas of the context to a tape of the shared stream, and tells which
    /// canvas it reads, if any. `write` must not use the transport.
    fn append_command(&self, canvas_read: Option<CanvasId>, write: impl FnOnce(&mut Vec<u8>));
    fn add_font(&self, font: &Self::Font) -> FontResourceId;
    fn add_image_frame(&self, frame: &Self::ImageFrame) -> ImageFrameResourceId;
    /// Keeps the held video frame until the Compositor has drawn the records that name it.
    fn retain_video_frame_hold(&self, hold: &Self::VideoFrameHold);
    fn record_present(&self);
    fn pending_batch(&self) -> PendingBatch;
    fn flush(&self);

    /// Unpremultiplied pixels come back as RGBA8888, premultiplied pixels as BGRA8888, in the color space.
    fn read_back_pixels(
        &self,
        rect: IntRect,
        alpha_type: AlphaType,
        color_space: ColorSpace,
    ) -> Option<Self::ImageFrame>;
}

fn path_of_rect(rect: FloatRect) -> Path {
    let mut path = Path::new();
    path.move_to(rect.top_left());
    path.line_to(rect.top_right());
    path.line_to(rect.bottom_right());
    path.line_to(rect.bottom_left());
    path.close();
    path
}

/// What decides, of the state that the Compositor draws with, where a draw reaches.
#[derive(Clone, Copy, Default)]
struct RecordedState {
    transform: AffineTransform,
    is_clipped: bool,
}

pub struct Recorder<T: Transport> {
    transport: T,
    size: IntSize,
    state: RecordedState,
    saved_states: Vec<RecordedState>,
}

impl<T: Transport> Recorder<T> {
    pub fn new(transport: T) -> Self {
        Self {
            transport,
            size: IntSize::default(),
            state: RecordedState::default(),
            saved_states: Vec::new(),
        }
    }

    pub fn create_context(
        &mut self,
        size: IntSize,
        alpha: bool,
        will_read_frequently: bool,
        color_space: ColorSpace,
    ) -> bool {
        self.size = size;
        self.transport
            .create_context(size, alpha, will_read_frequently, color_space)
    }

    pub fn canvas_id(&self) -> Option<CanvasId> {
        self.transport.canvas_id()
    }

    pub fn destroy_context(&self) {
        self.transport.destroy_context();
    }

    pub fn flush(&self) {
        self.transport.flush();
    }

    pub fn read_back_pixels(
        &self,
        rect: IntRect,
        alpha_type: AlphaType,
        color_space: ColorSpace,
    ) -> Option<T::ImageFrame> {
        self.transport.read_back_pixels(rect, alpha_type, color_space)
    }

    /// Makes what the canvas has drawn so far the content that the page shows.
    pub fn present(&self) {
        self.transport.record_present();
    }

    /// Sends the shared stream once it holds a batch. A caller does this before it adds the resources of what it
    /// records, so that they travel in the batch of the records that name them.
    pub fn prepare_to_record(&self) {
        if self.transport.pending_batch().is_full() {
            self.transport.flush();
        }
    }

    /// Adds the image of a pattern to the stream, for a paint to name.
    pub fn add_image_frame(&self, frame: &T::ImageFrame) -> ImageFrameResourceId {
        self.transport.add_image_frame(frame)
    }

    fn record(&mut self, write: impl FnOnce(&mut TapeWriter)) {
        self.record_reading_canvas(None, write);
    }

    fn record_reading_canvas(&mut self, canvas_read: Option<CanvasId>, write: impl FnOnce(&mut TapeWriter)) {
        self.transport
            .append_command(canvas_read, |tape| write(&mut TapeWriter::new(tape)));
    }

    fn canvas_rect(&self) -> FloatRect {
        IntRect::new(0, 0, self.size.width, self.size.height).to_float()
    }

    fn draw_within_bounds_may_cover_canvas(&self, bounds: impl FnOnce() -> FloatRect) -> bool {
        // OPTIMIZATION: A clipped draw cannot become a clear. Avoid walking the path in that case.
        !self.state.is_clipped
            && self
                .state
                .transform
                .map_rect(bounds())
                .contains_rect(self.canvas_rect())
    }

    fn surely_covers_canvas(&self, path: &Path, winding_rule: WindingRule) -> bool {
        // OPTIMIZATION: The bounds rule out nearly every path without making a copy of it.
        self.draw_within_bounds_may_cover_canvas(|| FloatRect::from_array(path.bounding_box()))
            && path
                .copy_transformed(self.state.transform.values)
                .surely_covers_rect(self.canvas_rect(), winding_rule)
    }

    /// A fill that replaces every pixel of the canvas with one color is recorded as a clear with it, so that what was
    /// drawn before does not have to be.
    pub fn fill_path(&mut self, path: &Path, paint: &Paint, winding_rule: WindingRule, compositing: &Compositing) {
        if let Paint::Color(color) = *paint
            && compositing.replaces_what_is_below_with_opaque_color()
            && color.alpha() == 255
            && self.surely_covers_canvas(path, winding_rule)
        {
            self.clear_canvas(color);
            return;
        }
        self.record(|tape| tape.fill_path(path, paint, winding_rule, compositing));
    }

    pub fn stroke_path(&mut self, path: &Path, paint: &Paint, stroke: &Stroke, compositing: &Compositing) {
        self.record(|tape| tape.stroke_path(path, paint, stroke, compositing));
    }

    /// Draws the glyphs of a text as one draw. Each run is a font and how many of the next glyphs it draws.
    pub fn draw_glyph_runs(
        &mut self,
        runs: &[(&T::Font, usize)],
        glyphs: &[DisplayListGlyph],
        translation: FloatPoint,
        horizontal_scale: f32,
        paint: &Paint,
        compositing: &Compositing,
    ) {
        let runs: Vec<Canvas2DGlyphRun> = runs
            .iter()
            .map(|(font, glyph_count)| Canvas2DGlyphRun {
                font_id: self.transport.add_font(font),
                glyph_count: *glyph_count as u64,
            })
            .collect();
        self.record(|tape| tape.draw_glyph_runs(&runs, glyphs, translation, horizontal_scale, paint, compositing));
    }

    pub fn clear_rect(&mut self, rect: FloatRect, color: Color) {
        if self.draw_within_bounds_may_cover_canvas(|| rect)
            && self.surely_covers_canvas(&path_of_rect(rect), WindingRule::Nonzero)
        {
            self.clear_canvas(color);
            return;
        }
        self.record(|tape| tape.clear_rect(rect, color));
    }

    pub fn draw_image_frame(
        &mut self,
        frame: &T::ImageFrame,
        dst_rect: FloatRect,
        src_rect: FloatRect,
        scaling_mode: ScalingMode,
        compositing: &Compositing,
    ) {
        let frame_id = self.transport.add_image_frame(frame);
        self.record(|tape| tape.draw_image_frame(frame_id, dst_rect, src_rect, scaling_mode, compositing));
    }

    /// Sets the pixels of the canvas at the position to unpremultiplied RGBA8888 pixels of the size, as putImageData()
    /// does. A small write carries its pixels in its record, which `copy_rows` appends them to one row after another,
    /// and a larger one carries the frame that `frame_of_pixels` makes of them. False if that makes none.
    pub fn put_pixels(
        &mut self,
        position: IntPoint,
        size: IntSize,
        color_space: ColorSpace,
        copy_rows: impl FnOnce(&mut Vec<u8>),
        frame_of_pixels: impl FnOnce() -> Option<T::ImageFrame>,
    ) -> bool {
        let replaces_every_pixel_of_canvas = position.x <= 0
            && position.y <= 0
            && i64::from(position.x) + i64::from(size.width) >= i64::from(self.size.width)
            && i64::from(position.y) + i64::from(size.height) >= i64::from(self.size.height);
        let pixels_size = usize::try_from(i64::from(size.width) * i64::from(size.height) * 4).unwrap_or(usize::MAX);
        if pixels_size > LARGEST_INLINE_PUT_PIXELS_SIZE {
            let Some(frame) = frame_of_pixels() else {
                return false;
            };
            let frame_id = self.transport.add_image_frame(&frame);
            self.record(|tape| tape.put_image_frame(frame_id, position, replaces_every_pixel_of_canvas));
            return true;
        }
        let mut pixels = Vec::with_capacity(pixels_size);
        copy_rows(&mut pixels);
        debug_assert_eq!(pixels.len(), pixels_size);
        self.record(|tape| tape.put_pixels(&pixels, position, size, color_space, replaces_every_pixel_of_canvas));
        true
    }

    pub fn draw_canvas(
        &mut self,
        source_canvas_id: CanvasId,
        dst_rect: FloatRect,
        src_rect: FloatRect,
        scaling_mode: ScalingMode,
        compositing: &Compositing,
    ) {
        self.record_reading_canvas(Some(source_canvas_id), |tape| {
            tape.draw_canvas(source_canvas_id, dst_rect, src_rect, scaling_mode, compositing);
        });
    }

    /// Draws the frame that `hold` keeps, of the video sink with the handle, at the generation.
    #[expect(
        clippy::too_many_arguments,
        reason = "the arguments of drawImage() for a video frame"
    )]
    pub fn draw_video_frame(
        &mut self,
        hold: &T::VideoFrameHold,
        video_sink_handle: u64,
        generation: u64,
        dst_rect: FloatRect,
        src_rect: FloatRect,
        scaling_mode: ScalingMode,
        compositing: &Compositing,
    ) {
        self.record(|tape| {
            tape.draw_video_frame(
                video_sink_handle,
                generation,
                dst_rect,
                src_rect,
                scaling_mode,
                compositing,
            );
        });
        self.transport.retain_video_frame_hold(hold);
    }

    pub fn set_transform(&mut self, transform: AffineTransform) {
        self.state.transform = transform;
        self.record(|tape| tape.set_transform(transform));
    }

    pub fn save(&mut self) {
        self.saved_states.push(self.state);
        self.record(|tape| tape.save());
    }

    pub fn restore(&mut self) {
        if let Some(state) = self.saved_states.pop() {
            self.state = state;
        }
        self.record(|tape| tape.restore());
    }

    pub fn clip_path(&mut self, path: &Path, winding_rule: WindingRule) {
        self.state.is_clipped = true;
        self.record(|tape| tape.clip_path(path, winding_rule));
    }

    pub fn reset(&mut self) {
        self.state = RecordedState::default();
        self.saved_states.clear();
        self.record(|tape| tape.reset());
    }

    pub fn clear_canvas(&mut self, color: Color) {
        self.record(|tape| tape.clear_canvas(color));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::display_list::builder::{for_each_command, read_command};
    use crate::display_list::canvas_2d::Canvas2DTapeSummary;
    use crate::display_list::validate::validate_canvas_2d_tape;
    use std::cell::{Cell, RefCell};

    #[derive(Debug, PartialEq)]
    enum Event {
        Record(DisplayListCommandType),
        AddFont(u64),
        AddImageFrame(u64),
        RetainVideoFrameHold(u32),
        Present,
        Flush,
        ReadBackPixels(IntRect),
    }

    const ID_OF_FRAME_READ_BACK: u64 = 7;

    // Plays the stream: a font and an image frame are their ids, and a video frame hold is a number.
    #[derive(Default)]
    struct FakeTransport {
        events: RefCell<Vec<Event>>,
        records: RefCell<Vec<Vec<u8>>>,
        pending_batch: Cell<PendingBatch>,
    }

    impl Transport for FakeTransport {
        type Font = u64;
        type ImageFrame = u64;
        type VideoFrameHold = u32;

        fn create_context(
            &self,
            size: IntSize,
            _alpha: bool,
            _will_read_frequently: bool,
            _color_space: ColorSpace,
        ) -> bool {
            size.width > 0 && size.height > 0
        }

        fn canvas_id(&self) -> Option<CanvasId> {
            Some(CanvasId(5))
        }

        fn destroy_context(&self) {}

        fn append_command(&self, _: Option<CanvasId>, write: impl FnOnce(&mut Vec<u8>)) {
            let mut record = Vec::new();
            write(&mut record);
            assert_eq!(validate_canvas_2d_tape(&record), Ok(()));
            let mut command_types = Vec::new();
            for_each_command(&record, |header, _, _| command_types.push(header.command_type));
            assert_eq!(command_types.len(), 1, "a record is one command");
            self.events.borrow_mut().push(Event::Record(command_types[0]));
            let mut pending_batch = self.pending_batch.get();
            pending_batch.command_count += 1;
            pending_batch.tape_size += record.len();
            self.pending_batch.set(pending_batch);
            self.records.borrow_mut().push(record);
        }

        fn add_font(&self, font: &u64) -> FontResourceId {
            self.events.borrow_mut().push(Event::AddFont(*font));
            FontResourceId(*font)
        }

        fn add_image_frame(&self, frame: &u64) -> ImageFrameResourceId {
            self.events.borrow_mut().push(Event::AddImageFrame(*frame));
            let mut pending_batch = self.pending_batch.get();
            pending_batch.image_frame_count += 1;
            self.pending_batch.set(pending_batch);
            ImageFrameResourceId(*frame)
        }

        fn retain_video_frame_hold(&self, hold: &u32) {
            self.events.borrow_mut().push(Event::RetainVideoFrameHold(*hold));
        }

        fn record_present(&self) {
            self.events.borrow_mut().push(Event::Present);
        }

        fn pending_batch(&self) -> PendingBatch {
            self.pending_batch.get()
        }

        fn flush(&self) {
            self.events.borrow_mut().push(Event::Flush);
            self.pending_batch.take();
        }

        fn read_back_pixels(&self, rect: IntRect, _alpha_type: AlphaType, _color_space: ColorSpace) -> Option<u64> {
            self.events.borrow_mut().push(Event::ReadBackPixels(rect));
            Some(ID_OF_FRAME_READ_BACK)
        }
    }

    fn payload_of(record: &[u8]) -> Vec<u8> {
        let mut payload = Vec::new();
        for_each_command(record, |_, _, bytes| payload = bytes.to_vec());
        payload
    }

    #[test]
    fn glyph_runs_add_their_fonts_before_their_record_names_them() {
        let glyph = DisplayListGlyph {
            position: FloatPoint { x: 0.0, y: 0.0 },
            glyph_id: 3,
        };
        let mut recorder = Recorder::new(FakeTransport::default());
        recorder.draw_glyph_runs(
            &[(&77, 2), (&78, 1)],
            &[glyph, glyph, glyph],
            FloatPoint { x: 1.0, y: 2.0 },
            0.5,
            &Paint::Color(Color(0xff00_0000)),
            &Compositing::default(),
        );
        assert_eq!(
            *recorder.transport.events.borrow(),
            [
                Event::AddFont(77),
                Event::AddFont(78),
                Event::Record(DisplayListCommandType::Canvas2DDrawGlyphRuns)
            ]
        );
        let command = read_command::<Canvas2DDrawGlyphRuns>(&payload_of(&recorder.transport.records.borrow()[0]));
        assert_eq!({ command.translation }, FloatPoint { x: 1.0, y: 2.0 });
        assert_eq!({ command.horizontal_scale }, 0.5);
    }

    #[test]
    fn an_image_and_a_video_frame_travel_beside_the_records_that_draw_them() {
        let mut recorder = Recorder::new(FakeTransport::default());
        let dst_rect = FloatRect::new(0.0, 0.0, 8.0, 8.0);
        let src_rect = FloatRect::new(0.0, 0.0, 4.0, 4.0);
        recorder.draw_image_frame(
            &9,
            dst_rect,
            src_rect,
            ScalingMode::BilinearMipmap,
            &Compositing::default(),
        );
        recorder.draw_video_frame(
            &4,
            11,
            12,
            dst_rect,
            src_rect,
            ScalingMode::NearestNeighbor,
            &Compositing::default(),
        );
        assert_eq!(
            *recorder.transport.events.borrow(),
            [
                Event::AddImageFrame(9),
                Event::Record(DisplayListCommandType::Canvas2DDrawImageFrame),
                Event::Record(DisplayListCommandType::Canvas2DDrawVideoFrame),
                Event::RetainVideoFrameHold(4),
            ]
        );
        let records = recorder.transport.records.borrow();
        let image = read_command::<Canvas2DDrawImageFrame>(&payload_of(&records[0]));
        assert_eq!({ image.frame_id }, ImageFrameResourceId(9));
        assert_eq!({ image.scaling_mode }, ScalingMode::BilinearMipmap);
        let video = read_command::<Canvas2DDrawVideoFrame>(&payload_of(&records[1]));
        assert_eq!((video.video_sink_handle, video.generation), (11, 12));
    }

    /// The number of commands that `record` records before the stream is sent.
    fn commands_in_batch(mut record: impl FnMut(&mut Recorder<FakeTransport>)) -> usize {
        let mut recorder = Recorder::new(FakeTransport::default());
        loop {
            recorder.prepare_to_record();
            if recorder.transport.events.borrow().last() == Some(&Event::Flush) {
                assert_eq!(recorder.transport.pending_batch(), PendingBatch::default());
                return recorder.transport.records.borrow().len();
            }
            record(&mut recorder);
        }
    }

    #[test]
    fn the_stream_is_sent_once_it_holds_a_batch() {
        assert_eq!(commands_in_batch(Recorder::save), PendingBatch::MAX_COMMAND_COUNT);
        let draw_image_frame = |recorder: &mut Recorder<FakeTransport>| {
            recorder.draw_image_frame(
                &9,
                FloatRect::default(),
                FloatRect::default(),
                ScalingMode::BilinearMipmap,
                &Compositing::default(),
            );
        };
        assert_eq!(commands_in_batch(draw_image_frame), PendingBatch::MAX_IMAGE_FRAME_COUNT);
        let put_pixels = |recorder: &mut Recorder<FakeTransport>| {
            let size = IntSize { width: 64, height: 64 };
            let copy_rows = |pixels: &mut Vec<u8>| pixels.resize(LARGEST_INLINE_PUT_PIXELS_SIZE, 0);
            assert!(recorder.put_pixels(IntPoint::default(), size, ColorSpace::Srgb, copy_rows, || None));
        };
        let largest_count = PendingBatch::MAX_TAPE_SIZE / LARGEST_INLINE_PUT_PIXELS_SIZE;
        assert_eq!(commands_in_batch(put_pixels), largest_count);
    }

    fn types_recorded_by(draw: impl FnOnce(&mut Recorder<FakeTransport>)) -> Vec<DisplayListCommandType> {
        let mut recorder = Recorder::new(FakeTransport::default());
        let size = IntSize { width: 100, height: 50 };
        assert!(recorder.create_context(size, true, false, ColorSpace::Srgb));
        draw(&mut recorder);
        let events = recorder.transport.events.borrow();
        events
            .iter()
            .filter_map(|event| match event {
                Event::Record(command_type) => Some(*command_type),
                _ => None,
            })
            .collect()
    }

    fn fill_rect(recorder: &mut Recorder<FakeTransport>, rect: FloatRect, color: Color, compositing: &Compositing) {
        recorder.fill_path(
            &path_of_rect(rect),
            &Paint::Color(color),
            WindingRule::EvenOdd,
            compositing,
        );
    }

    #[test]
    fn a_draw_that_replaces_every_pixel_with_one_color_is_recorded_as_a_clear() {
        const RED: Color = Color::from_rgb(255, 0, 0);
        let whole_canvas = FloatRect::new(0.0, 0.0, 100.0, 50.0);
        let half_of_canvas = FloatRect::new(0.0, 0.0, 50.0, 50.0);
        let twice_as_wide = AffineTransform::new(2.0, 0.0, 0.0, 1.0, 0.0, 0.0);
        let last_type_after =
            |prepare: &dyn Fn(&mut Recorder<FakeTransport>), rect, color, compositing: &Compositing| {
                *types_recorded_by(|recorder| {
                    prepare(recorder);
                    fill_rect(recorder, rect, color, compositing);
                })
                .last()
                .unwrap()
            };
        let plain = Compositing::default();
        let clear = DisplayListCommandType::Canvas2DClearCanvas;
        let fill = DisplayListCommandType::Canvas2DSolidFillPath;
        assert_eq!(last_type_after(&|_| {}, whole_canvas, RED, &plain), clear);
        assert_eq!(last_type_after(&|_| {}, half_of_canvas, RED, &plain), fill);
        assert_eq!(
            last_type_after(&|_| {}, whole_canvas, RED.with_alpha(254), &plain),
            fill
        );
        let faint = Compositing {
            global_alpha: 0.5,
            ..plain
        };
        assert_eq!(last_type_after(&|_| {}, whole_canvas, RED, &faint), fill);

        let scale = |recorder: &mut Recorder<FakeTransport>| recorder.set_transform(twice_as_wide);
        assert_eq!(last_type_after(&scale, half_of_canvas, RED, &plain), clear);
        let scroll = |recorder: &mut Recorder<FakeTransport>| {
            recorder.set_transform(AffineTransform::new(1.0, 0.0, 0.0, 1.0, -300.0, -20.0));
        };
        let what_is_scrolled_to = FloatRect::new(300.0, 20.0, 100.0, 50.0);
        assert_eq!(last_type_after(&scroll, what_is_scrolled_to, RED, &plain), clear);
        assert_eq!(last_type_after(&scroll, whole_canvas, RED, &plain), fill);
        let clip = |recorder: &mut Recorder<FakeTransport>| {
            recorder.save();
            recorder.set_transform(twice_as_wide);
            recorder.clip_path(&path_of_rect(half_of_canvas), WindingRule::Nonzero);
        };
        assert_eq!(last_type_after(&clip, whole_canvas, RED, &plain), fill);
        let clip_and_restore = |recorder: &mut Recorder<FakeTransport>| {
            clip(recorder);
            recorder.restore();
        };
        assert_eq!(last_type_after(&clip_and_restore, whole_canvas, RED, &plain), clear);
        assert_eq!(last_type_after(&clip_and_restore, half_of_canvas, RED, &plain), fill);
        let clip_and_reset = |recorder: &mut Recorder<FakeTransport>| {
            clip(recorder);
            recorder.reset();
        };
        assert_eq!(last_type_after(&clip_and_reset, whole_canvas, RED, &plain), clear);

        assert_eq!(
            types_recorded_by(|recorder| recorder.clear_rect(whole_canvas, RED)),
            [clear]
        );
        assert_eq!(
            types_recorded_by(|recorder| recorder.clear_rect(half_of_canvas, RED)),
            [DisplayListCommandType::Canvas2DClearRect]
        );
    }

    #[test]
    fn a_put_says_whether_it_replaces_every_pixel_of_the_canvas() {
        let canvas_size = IntSize { width: 100, height: 50 };
        // The pixels of the first canvas travel in a frame, and those of the second one in the record.
        for canvas_size in [canvas_size, IntSize { width: 64, height: 64 }] {
            let replaces_every_pixel = |position: IntPoint| {
                let mut recorder = Recorder::new(FakeTransport::default());
                assert!(recorder.create_context(canvas_size, true, false, ColorSpace::Srgb));
                let pixels_size = usize::try_from(canvas_size.width * canvas_size.height * 4).unwrap();
                let copy_rows = |pixels: &mut Vec<u8>| pixels.resize(pixels_size, 0);
                assert!(recorder.put_pixels(position, canvas_size, ColorSpace::Srgb, copy_rows, || Some(1)));
                let records = recorder.transport.records.borrow();
                Canvas2DTapeSummary::of(records.last().unwrap()).replaces_every_pixel
            };
            assert!(replaces_every_pixel(IntPoint { x: 0, y: 0 }));
            assert!(!replaces_every_pixel(IntPoint { x: 1, y: 0 }));
            assert!(!replaces_every_pixel(IntPoint { x: 0, y: -1 }));
        }
    }

    #[test]
    fn the_calls_of_the_context_reach_the_transport() {
        let mut recorder = Recorder::new(FakeTransport::default());
        assert!(recorder.create_context(IntSize { width: 2, height: 2 }, true, false, ColorSpace::Srgb));
        assert_eq!(recorder.canvas_id(), Some(CanvasId(5)));
        recorder.present();
        recorder.flush();
        let rect = IntRect::new(1, 1, 1, 1);
        assert_eq!(
            recorder.read_back_pixels(rect, AlphaType::Premultiplied, ColorSpace::Srgb),
            Some(ID_OF_FRAME_READ_BACK)
        );
        recorder.destroy_context();
        assert_eq!(
            *recorder.transport.events.borrow(),
            [Event::Present, Event::Flush, Event::ReadBackPixels(rect)]
        );
    }

    #[test]
    fn a_small_put_carries_its_pixels_and_a_larger_one_a_frame() {
        let mut recorder = Recorder::new(FakeTransport::default());
        let position = IntPoint { x: 3, y: 4 };
        // Two rows of two pixels, from a source whose rows are three pixels apart.
        let source: Vec<u8> = (0..24).collect();
        assert!(recorder.put_pixels(
            position,
            IntSize { width: 2, height: 2 },
            ColorSpace::DisplayP3,
            |pixels| {
                for row in source.chunks(12) {
                    pixels.extend_from_slice(&row[..8]);
                }
            },
            || panic!("a small write makes no frame"),
        ));
        let large = IntSize { width: 65, height: 65 };
        assert!(recorder.put_pixels(
            position,
            large,
            ColorSpace::Srgb,
            |_| panic!("a larger write copies no rows"),
            || Some(12),
        ));
        assert!(!recorder.put_pixels(
            position,
            large,
            ColorSpace::Srgb,
            |_| panic!("a larger write copies no rows"),
            || None,
        ));
        assert_eq!(
            *recorder.transport.events.borrow(),
            [
                Event::Record(DisplayListCommandType::Canvas2DPutPixels),
                Event::AddImageFrame(12),
                Event::Record(DisplayListCommandType::Canvas2DPutImageFrame),
            ]
        );
        let payload = payload_of(&recorder.transport.records.borrow()[0]);
        let command = read_command::<Canvas2DPutPixels>(&payload);
        assert_eq!({ command.position }, position);
        assert_eq!({ command.size }, IntSize { width: 2, height: 2 });
        assert_eq!(command.color_space, ColorSpace::DisplayP3);
        let pixels = &payload[command.pixels.offset as usize..][..command.pixels.size as usize];
        assert_eq!(pixels, [(0..8).collect::<Vec<u8>>(), (12..20).collect()].concat());
    }
}
