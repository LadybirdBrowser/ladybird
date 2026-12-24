/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::bitmap::{AlphaType, Bitmap, BitmapBuffer, BitmapFormat, Pixel};
use crate::image_decoder::{DecodeError, EncodedImage, ImageDecoder, OpenImage};
use ak::{Span, SpanMut};
use libimagedecoderclient_rust::image::IntSize;
use std::ffi::c_void;
use std::ptr::NonNull;

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum GifStatus {
    Ok,
    EndOfFile,
    Failed,
}

/// What happens to the area of a frame before the next one is drawn.
#[repr(u8)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum GifDisposal {
    #[default]
    None,
    RestoreBackground,
    RestorePrevious,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct GifFrame {
    pub duration_in_milliseconds: u32,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub disposal: GifDisposal,
}

// Libraries/LibImageDecoders/GIFShim.cpp implements these with the GIF decoder of Wuffs.
unsafe extern "C" {
    /// Opens a GIF file, which must stay where it is until the decoder is closed, or gives null.
    fn ladybird_gif_open(data: Span<'_, u8>, size: *mut IntSize) -> *mut c_void;
    fn ladybird_gif_close(decoder: *mut c_void);
    /// Moves on to the next frame, whether or not the pixels of the last one were decoded.
    fn ladybird_gif_next_frame(decoder: *mut c_void, frame: *mut GifFrame) -> GifStatus;
    /// Draws the frame over the BGRA pixels of the canvas, which has the size of the image and no padding.
    fn ladybird_gif_draw_frame(decoder: *mut c_void, canvas: SpanMut<'_, u8>) -> bool;
    /// How often the frames seen so far are to be played, or 0 for forever.
    fn ladybird_gif_loop_count(decoder: *mut c_void) -> u32;
}

struct Decoder {
    raw: NonNull<c_void>,
    /// The decoder reads from this until it is closed.
    _data: EncodedImage,
}

// SAFETY: The decoder is not tied to a thread, and this is its only owner.
unsafe impl Send for Decoder {}

impl Decoder {
    fn open(data: &EncodedImage) -> Result<(Self, IntSize), DecodeError> {
        let mut size = IntSize::default();
        // SAFETY: The size is valid for writes, and the data outlives the decoder.
        let raw = unsafe { ladybird_gif_open(Span::new(data), &raw mut size) };
        let decoder = Self {
            raw: NonNull::new(raw).ok_or(DecodeError("Failed to read the header of a GIF"))?,
            _data: data.clone(),
        };
        Ok((decoder, size))
    }

    fn next_frame(&mut self) -> Result<Option<GifFrame>, DecodeError> {
        let mut frame = GifFrame::default();
        // SAFETY: The decoder is open, and the pointer is valid.
        match unsafe { ladybird_gif_next_frame(self.raw.as_ptr(), &raw mut frame) } {
            GifStatus::Ok => Ok(Some(frame)),
            GifStatus::EndOfFile => Ok(None),
            GifStatus::Failed => Err(DecodeError("Failed to read a frame of a GIF")),
        }
    }

    fn draw_frame(&mut self, canvas: &mut [Pixel]) -> Result<(), DecodeError> {
        // SAFETY: The decoder is open.
        if unsafe { ladybird_gif_draw_frame(self.raw.as_ptr(), SpanMut::new(canvas.as_flattened_mut())) } {
            Ok(())
        } else {
            Err(DecodeError("Failed to decode a frame of a GIF"))
        }
    }

    fn loop_count(&self) -> u32 {
        // SAFETY: The decoder is open.
        unsafe { ladybird_gif_loop_count(self.raw.as_ptr()) }
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: The decoder is open, and nothing uses it afterwards.
        unsafe { ladybird_gif_close(self.raw.as_ptr()) };
    }
}

/// The animation, drawn up to one of its frames.
struct Playback {
    decoder: Decoder,
    canvas: Vec<Pixel>,
    /// What a frame that restores the previous canvas is drawn over.
    saved_canvas: Vec<Pixel>,
    width: usize,
    drawn_frame_count: usize,
    last_frame: GifFrame,
}

impl Playback {
    fn new(data: &EncodedImage) -> Result<Self, DecodeError> {
        let (decoder, size) = Decoder::open(data)?;
        let (width, height) = (size.width as usize, size.height as usize);
        Ok(Self {
            decoder,
            canvas: vec![[0; 4]; width * height],
            saved_canvas: Vec::new(),
            width,
            drawn_frame_count: 0,
            last_frame: GifFrame::default(),
        })
    }

    fn dispose_of_last_frame(&mut self) {
        match self.last_frame.disposal {
            GifDisposal::None => {}
            GifDisposal::RestoreBackground => {
                let frame = &self.last_frame;
                let start = self.width.min(frame.x as usize);
                let end = self.width.min(start + frame.width as usize);
                let rows = self.canvas.chunks_exact_mut(self.width);
                for row in rows.skip(frame.y as usize).take(frame.height as usize) {
                    row[start..end].fill([0; 4]);
                }
            }
            GifDisposal::RestorePrevious => self.canvas.copy_from_slice(&self.saved_canvas),
        }
    }

    fn draw_next_frame(&mut self) -> Result<(), DecodeError> {
        self.dispose_of_last_frame();
        let frame = self
            .decoder
            .next_frame()?
            .ok_or(DecodeError("The GIF ends before the frame"))?;
        if frame.disposal == GifDisposal::RestorePrevious && self.last_frame.disposal != GifDisposal::RestorePrevious {
            self.saved_canvas.clone_from(&self.canvas);
        }
        let result = self.decoder.draw_frame(&mut self.canvas);
        // A first frame that is damaged shows what could be decoded of it.
        if self.drawn_frame_count > 0 {
            result?;
        }
        self.drawn_frame_count += 1;
        self.last_frame = frame;
        Ok(())
    }
}

struct Gif {
    data: EncodedImage,
    size: IntSize,
    playback: Option<Playback>,
}

pub fn sniff(data: &[u8]) -> bool {
    data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a")
}

pub fn open(data: &EncodedImage) -> Result<OpenImage, DecodeError> {
    let (mut decoder, size) = Decoder::open(data)?;
    let mut frame_durations = Vec::new();
    loop {
        match decoder.next_frame() {
            // INTEROP: A frame with next to no duration is shown for a tenth of a second.
            Ok(Some(frame)) if frame.duration_in_milliseconds <= 10 => frame_durations.push(100),
            Ok(Some(frame)) => frame_durations.push(frame.duration_in_milliseconds),
            Err(error) if frame_durations.is_empty() => return Err(error),
            // Data that is damaged or cut off after a frame leaves the frames before.
            Ok(None) | Err(_) => break,
        }
    }
    if frame_durations.is_empty() {
        return Err(DecodeError("The GIF has no frames"));
    }
    let gif = Gif {
        data: data.clone(),
        size,
        playback: None,
    };
    Ok(OpenImage {
        frame_durations,
        loop_count: decoder.loop_count(),
        ..OpenImage::new(size, gif)
    })
}

impl ImageDecoder for Gif {
    fn frame(&mut self, index: usize, _reduction_denominator: u8) -> Result<Bitmap, DecodeError> {
        let mut bitmap = BitmapBuffer::new(BitmapFormat::BGRA8888, AlphaType::Unpremultiplied, self.size)?;

        // A frame that comes before the last one drawn takes starting over. So does any frame after a failure.
        let mut playback = match self.playback.take() {
            Some(playback) if index + 1 >= playback.drawn_frame_count => playback,
            _ => Playback::new(&self.data)?,
        };
        while playback.drawn_frame_count <= index {
            playback.draw_next_frame()?;
        }
        for (row, source) in bitmap.rows_mut().zip(playback.canvas.chunks_exact(playback.width)) {
            row.copy_from_slice(source);
        }
        self.playback = Some(playback);
        Ok(bitmap.into_bitmap())
    }
}
