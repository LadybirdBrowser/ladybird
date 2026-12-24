/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::ipc_types::{
    Gfx_DecodedImageFrame, Gfx_IntSize, IPC_BufferCopiedOnReceipt, ImageDecoder_ImageData, ImageDecoder_ImageResult,
};
use libimagedecoderclient_rust::frame::FrameGainMap;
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
    let result = match data.into_received_bytes() {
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
            first_frame: None,
            frame_durations: image.frame_durations,
            loop_count: 0,
            natural_size: image.size,
            can_decode_at_reduced_sizes: image.can_decode_at_reduced_sizes,
        });
    }

    // A client that plays an animation opens it for the frames after the first.
    let frame = image.frame(0, ideal_size)?.into_premultiplied();
    let gain_map = if image.frame_durations.len() > 1 {
        None
    } else {
        image.gain_map(ideal_size)
    };
    Ok(ImageDecoder_ImageData {
        first_frame: Some(Gfx_DecodedImageFrame {
            pixels: frame.share(image.color_space)?,
            gain_map: match gain_map {
                Some(gain_map) => Some(FrameGainMap {
                    metadata: gain_map.metadata,
                    image: gain_map.image.share(ColorSpace::Srgb)?,
                }),
                None => None,
            },
        }),
        frame_durations: image.frame_durations,
        loop_count: image.loop_count,
        natural_size: if image.can_decode_at_reduced_sizes {
            image.size
        } else {
            frame.size()
        },
        can_decode_at_reduced_sizes: image.can_decode_at_reduced_sizes,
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
    ) -> Result<Vec<Gfx_DecodedImageFrame>, DecodeError> {
        let mut image = self.image.lock().unwrap();
        let mut frames = Vec::new();
        if is_cancelled.load(Ordering::Relaxed) {
            return Ok(frames);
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
                Ok(frame) => {
                    let frame = frame.into_premultiplied().reduced(reduction_denominator)?;
                    frames.push(Gfx_DecodedImageFrame {
                        pixels: frame.share(image.color_space.clone())?,
                        gain_map: None,
                    });
                }
                Err(error) if frames.is_empty() => return Err(error),
                Err(_) => break,
            }
        }
        Ok(frames)
    }
}
