/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::ipc_types::{
    Gfx_BitmapSequence, Gfx_IntSize, IPC_BufferCopiedOnReceipt, ImageDecoder_ImageData, ImageDecoder_ImageResult,
};
use libimagedecoderclient_rust::image::ColorSpace;
use libimagedecoders_rust::image_decoder::{DecodeError, EncodedImage, OpenImage};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// Whether an image reaches the limit from which its frame is left out of the answer.
fn leaves_out_frame(image: &OpenImage, still_frame_byte_limit: Option<u64>) -> bool {
    // The largest side of a bitmap, as Gfx::Bitmap::size_would_overflow() has it.
    const MAX_SIDE: i32 = u16::MAX as i32;

    let (Some(limit), true) = (still_frame_byte_limit, image.header_tells_still_image) else {
        return false;
    };
    // An image that is too large to be decoded is decoded anyway, which fails it now rather than once its frame is needed.
    let Gfx_IntSize { width, height } = image.size;
    if !(1..=MAX_SIDE).contains(&width) || !(1..=MAX_SIDE).contains(&height) {
        return false;
    }
    let byte_count = i64::from(width) * i64::from(height) * 4;
    byte_count <= i64::from(i32::MAX) && byte_count as u64 >= limit
}

pub fn decode_image(
    data: IPC_BufferCopiedOnReceipt,
    ideal_size: Option<Gfx_IntSize>,
    still_frame_byte_limit: Option<u64>,
) -> ImageDecoder_ImageResult {
    let result = match data.bytes {
        Some(data) => open_and_decode(&Arc::new(data), ideal_size, still_frame_byte_limit),
        None => Err(DecodeError("The encoded data is invalid")),
    };
    match result {
        Ok(image) => ImageDecoder_ImageResult::Decoded(image),
        Err(error) => ImageDecoder_ImageResult::Failed(format!("Decoding failed: {error}").into()),
    }
}

fn open_and_decode(
    data: &EncodedImage,
    ideal_size: Option<Gfx_IntSize>,
    still_frame_byte_limit: Option<u64>,
) -> Result<ImageDecoder_ImageData, DecodeError> {
    let mut image = OpenImage::open(data)?;
    if leaves_out_frame(&image, still_frame_byte_limit) {
        return Ok(ImageDecoder_ImageData {
            is_animated: false,
            loop_count: 0,
            bitmaps: Gfx_BitmapSequence::default(),
            durations: Vec::new(),
            color_profile: ColorSpace::Srgb,
            gain_map: None,
            natural_size: image.size,
            can_decode_at_reduced_sizes: image.can_decode_at_reduced_sizes,
        });
    }

    // A client that plays an animation opens it for the frames after the first.
    let frame = image.frame(0, ideal_size)?.into_premultiplied();
    let is_animated = image.frame_durations.len() > 1;
    Ok(ImageDecoder_ImageData {
        is_animated,
        loop_count: image.loop_count,
        gain_map: if is_animated { None } else { image.gain_map(ideal_size) },
        natural_size: if image.can_decode_at_reduced_sizes {
            image.size
        } else {
            frame.size()
        },
        bitmaps: Gfx_BitmapSequence(vec![frame]),
        can_decode_at_reduced_sizes: image.can_decode_at_reduced_sizes,
        durations: image.frame_durations,
        color_profile: image.color_space,
    })
}

/// An animation that a client opened. Its decoder is made along with the first frames that are asked for.
pub struct Animation {
    data: EncodedImage,
    image: Mutex<Option<OpenImage>>,
}

impl Animation {
    pub fn new(data: EncodedImage) -> Self {
        Self {
            data,
            image: Mutex::new(None),
        }
    }

    /// Decodes frames at 1/reduction_denominator of the size of the image. Frames that come before one that fails to
    /// decode, or before the client gives up on them, are given on their own.
    pub fn decode_frames(
        &self,
        start_frame_index: u32,
        count: u32,
        reduction_denominator: u8,
        is_cancelled: &AtomicBool,
    ) -> Result<Gfx_BitmapSequence, DecodeError> {
        let mut image = self.image.lock().unwrap();
        let mut bitmaps = Vec::new();
        if is_cancelled.load(Ordering::Relaxed) {
            return Ok(Gfx_BitmapSequence(bitmaps));
        }
        let image = match &mut *image {
            Some(image) => image,
            empty => empty.insert(OpenImage::open(&self.data)?),
        };

        let start = start_frame_index as usize;
        let frame_count = image.frame_durations.len();
        if start >= frame_count {
            return Err(DecodeError("There is no such frame"));
        }
        for index in start..frame_count.min(start + count as usize) {
            if is_cancelled.load(Ordering::Relaxed) {
                break;
            }
            match image.frame(index, None) {
                Ok(frame) => bitmaps.push(frame.into_premultiplied().reduced(reduction_denominator)?),
                Err(error) if bitmaps.is_empty() => return Err(error),
                Err(_) => break,
            }
        }
        Ok(Gfx_BitmapSequence(bitmaps))
    }
}
