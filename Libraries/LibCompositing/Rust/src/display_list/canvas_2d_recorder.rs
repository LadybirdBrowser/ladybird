/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The recorder of a 2D canvas, which writes a record for each command of the canvas and hands it, with the fonts, the
//! image frames and the video frames that it names, to the stream that WebContent shares between its canvases.

use super::canvas_2d::{Compositing, Paint, Stroke, TapeWriter};
use super::commands::*;
use super::path_shape::ShapeOfPath;
use crate::ipc_types::Web_Bindings_PredefinedColorSpace;
use libgfx_rust::path::Path;
use libgfx_rust::{
    AffineTransform, Color, FloatPoint, FloatRect, IntPoint, IntRect, IntSize, ScalingMode, WindingRule,
};
use libipc_rust::wire::{Decode, Encode};

pub const MAX_PENDING_COMMANDS: usize = 1024;

/// Each is a bitmap that an IPC attachment carries, so their number has to stay small.
pub const MAX_PENDING_IMAGE_FRAMES: usize = 64;

// The values of Gfx::AlphaType.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[repr(u8)]
pub enum AlphaType {
    Premultiplied,
    Unpremultiplied,
}

pub use super::commands::Canvas2DColorSpace as ColorSpace;

/// See `max_canvas_area` in LibCompositing/CanvasSize.h.
pub const MAX_CANVAS_AREA: i64 = 16384 * 16384;

/// See `max_canvas_2d_side` in LibCompositing/CanvasSize.h.
pub const MAX_CANVAS_2D_SIDE: i32 = 16384;

/// The most bytes of pixels that a putImageData() write carries in its record, rather than in a frame of its own. A
/// frame is shared memory, which the Compositor holds a file descriptor for until it plays the write, so a script that
/// writes many small images in a loop would otherwise run it out of descriptors.
pub const LARGEST_INLINE_PUT_PIXELS_SIZE: usize = 16 * 1024;

pub fn is_valid_canvas_2d_size(size: IntSize) -> bool {
    (1..=MAX_CANVAS_2D_SIDE).contains(&size.width) && (1..=MAX_CANVAS_2D_SIDE).contains(&size.height)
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
    /// A Gfx::Font.
    type Font: ?Sized;
    /// A Gfx::DecodedImageFrame.
    type ImageFrame;
    /// A Compositing::VideoFrameHold.
    type VideoFrameHold: ?Sized;

    fn create_context(&self, size: IntSize, alpha: bool, will_read_frequently: bool, color_space: ColorSpace) -> bool;
    fn canvas_id(&self) -> Option<CanvasId>;
    fn destroy_context(&self);

    /// Appends one record for the canvas of the context to the shared stream.
    fn append_command(&self, record: &[u8]);
    fn add_font(&self, font: &Self::Font) -> FontResourceId;
    fn add_image_frame(&self, frame: &Self::ImageFrame) -> ImageFrameResourceId;
    /// Keeps the held video frame until the Compositor has drawn the records that name it.
    fn retain_video_frame_hold(&self, hold: &Self::VideoFrameHold);
    fn record_present(&self);
    /// The number of records that the shared stream holds for every canvas.
    fn pending_command_count(&self) -> usize;
    fn pending_image_frame_count(&self) -> usize;
    fn flush(&self);

    /// Unpremultiplied pixels come back as RGBA8888, premultiplied pixels as BGRA8888, in the color space.
    fn read_back_pixels(
        &self,
        rect: IntRect,
        alpha_type: AlphaType,
        color_space: ColorSpace,
    ) -> Option<Self::ImageFrame>;
}

pub struct Recorder<T: Transport> {
    transport: T,
    tape: TapeWriter,
}

impl<T: Transport> Recorder<T> {
    pub fn new(transport: T) -> Self {
        Self {
            transport,
            tape: TapeWriter::default(),
        }
    }

    pub fn create_context(
        &self,
        size: IntSize,
        alpha: bool,
        will_read_frequently: bool,
        color_space: ColorSpace,
    ) -> bool {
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
        if self.transport.pending_command_count() >= MAX_PENDING_COMMANDS
            || self.transport.pending_image_frame_count() >= MAX_PENDING_IMAGE_FRAMES
        {
            self.transport.flush();
        }
    }

    /// Adds the image of a pattern to the stream, for a paint to name.
    pub fn add_image_frame(&self, frame: &T::ImageFrame) -> ImageFrameResourceId {
        self.transport.add_image_frame(frame)
    }

    fn record(&mut self, write: impl FnOnce(&mut TapeWriter)) {
        self.tape.clear();
        write(&mut self.tape);
        self.transport.append_command(self.tape.bytes());
    }

    pub fn fill_path(
        &mut self,
        path: &Path,
        shape: Option<&ShapeOfPath>,
        paint: &Paint,
        winding_rule: WindingRule,
        compositing: &Compositing,
    ) {
        self.record(|tape| tape.fill_path(path, shape, paint, winding_rule, compositing));
    }

    pub fn stroke_path(
        &mut self,
        path: &Path,
        shape: Option<&ShapeOfPath>,
        paint: &Paint,
        stroke: &Stroke,
        compositing: &Compositing,
    ) {
        self.record(|tape| tape.stroke_path(path, shape, paint, stroke, compositing));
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
        let pixels_size = usize::try_from(i64::from(size.width) * i64::from(size.height) * 4).unwrap_or(usize::MAX);
        if pixels_size > LARGEST_INLINE_PUT_PIXELS_SIZE {
            let Some(frame) = frame_of_pixels() else {
                return false;
            };
            let frame_id = self.transport.add_image_frame(&frame);
            self.record(|tape| tape.put_image_frame(frame_id, position));
            return true;
        }
        let mut pixels = Vec::with_capacity(pixels_size);
        copy_rows(&mut pixels);
        debug_assert_eq!(pixels.len(), pixels_size);
        self.record(|tape| tape.put_pixels(&pixels, position, size, color_space));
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
        self.record(|tape| tape.draw_canvas(source_canvas_id, dst_rect, src_rect, scaling_mode, compositing));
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
        self.record(|tape| tape.set_transform(transform));
    }

    pub fn save(&mut self) {
        self.record(TapeWriter::save);
    }

    pub fn restore(&mut self) {
        self.record(TapeWriter::restore);
    }

    pub fn clip_path(&mut self, path: &Path, shape: Option<&ShapeOfPath>, winding_rule: WindingRule) {
        self.record(|tape| tape.clip_path(path, shape, winding_rule));
    }

    pub fn reset(&mut self) {
        self.record(TapeWriter::reset);
    }

    pub fn clear_canvas(&mut self, color: Color) {
        self.record(|tape| tape.clear_canvas(color));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::display_list::builder::{for_each_command, read_command};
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
        pending_command_count: Cell<usize>,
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

        fn append_command(&self, record: &[u8]) {
            assert_eq!(validate_canvas_2d_tape(record), Ok(()));
            let mut command_types = Vec::new();
            for_each_command(record, |header, _, _| command_types.push(header.command_type));
            assert_eq!(command_types.len(), 1, "a record is one command");
            self.events.borrow_mut().push(Event::Record(command_types[0]));
            self.records.borrow_mut().push(record.to_vec());
            self.pending_command_count.set(self.pending_command_count.get() + 1);
        }

        fn add_font(&self, font: &u64) -> FontResourceId {
            self.events.borrow_mut().push(Event::AddFont(*font));
            FontResourceId(*font)
        }

        fn add_image_frame(&self, frame: &u64) -> ImageFrameResourceId {
            self.events.borrow_mut().push(Event::AddImageFrame(*frame));
            ImageFrameResourceId(*frame)
        }

        fn retain_video_frame_hold(&self, hold: &u32) {
            self.events.borrow_mut().push(Event::RetainVideoFrameHold(*hold));
        }

        fn record_present(&self) {
            self.events.borrow_mut().push(Event::Present);
        }

        fn pending_command_count(&self) -> usize {
            self.pending_command_count.get()
        }

        fn pending_image_frame_count(&self) -> usize {
            0
        }

        fn flush(&self) {
            self.events.borrow_mut().push(Event::Flush);
            self.pending_command_count.set(0);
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
        assert_eq!(command.translation, FloatPoint { x: 1.0, y: 2.0 });
        assert_eq!(command.horizontal_scale, 0.5);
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
        assert_eq!(image.frame_id, ImageFrameResourceId(9));
        assert_eq!(image.scaling_mode, ScalingMode::BilinearMipmap);
        let video = read_command::<Canvas2DDrawVideoFrame>(&payload_of(&records[1]));
        assert_eq!((video.video_sink_handle, video.generation), (11, 12));
    }

    #[test]
    fn the_stream_is_sent_once_it_holds_a_batch() {
        let mut recorder = Recorder::new(FakeTransport::default());
        for _ in 0..MAX_PENDING_COMMANDS - 1 {
            recorder.prepare_to_record();
            recorder.save();
        }
        recorder.prepare_to_record();
        assert!(!recorder.transport.events.borrow().contains(&Event::Flush));
        recorder.restore();
        recorder.prepare_to_record();
        assert_eq!(recorder.transport.events.borrow().last(), Some(&Event::Flush));
        assert_eq!(recorder.transport.pending_command_count(), 0);
    }

    #[test]
    fn the_calls_of_the_context_reach_the_transport() {
        let recorder = Recorder::new(FakeTransport::default());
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
        assert_eq!(command.position, position);
        assert_eq!(command.size, IntSize { width: 2, height: 2 });
        assert_eq!(command.color_space, ColorSpace::DisplayP3);
        let pixels = &payload[command.pixels.offset as usize..][..command.pixels.size as usize];
        assert_eq!(pixels, [(0..8).collect::<Vec<u8>>(), (12..20).collect()].concat());
    }
}
