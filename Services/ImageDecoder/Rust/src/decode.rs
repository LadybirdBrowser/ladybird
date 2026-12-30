/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::ipc_types::{
    Gfx_DecodedImageFrame, Gfx_IntSize, IPC_BufferCopiedOnReceipt, ImageDecoder_ImageData, ImageDecoder_ImageResult,
};
use libimagedecoders_rust::bitmap::Bitmap;
use libimagedecoders_rust::image_decoder::{DecodeError, EncodedImage, GainMap, OpenImage};
use libimagedecoders_rust::memory::{self, Budget};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// Whether an image reaches the limit from which its frame is left out of the answer. One that is too large to be
/// decoded, or for the memory that its decoder may ever hold at the only size it decodes at, is decoded anyway, which
/// fails it now rather than once its frame is needed.
fn leaves_out_frame(image: &OpenImage, still_frame_byte_limit: Option<u64>) -> bool {
    let byte_count = image.size.byte_count_of_bitmap();
    let byte_count_and_limit = byte_count
        .filter(|&byte_count| image.can_decode_at_reduced_sizes || memory::can_ever_hold(byte_count))
        .zip(still_frame_byte_limit);
    image.header_tells_still_image && byte_count_and_limit.is_some_and(|(byte_count, limit)| byte_count >= limit)
}

pub fn decode_image(
    data: IPC_BufferCopiedOnReceipt,
    ideal_size: Option<Gfx_IntSize>,
    still_frame_byte_limit: Option<u64>,
    premultiply_alpha: bool,
) -> ImageDecoder_ImageResult {
    let result = match data.into_received_bytes() {
        Some(data) => open_and_decode(&Arc::new(data), ideal_size, still_frame_byte_limit, premultiply_alpha),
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
    premultiply_alpha: bool,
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
    let frame = image.frame(0, ideal_size)?;
    let frame = if premultiply_alpha {
        frame.into_premultiplied()
    } else {
        frame.into_unpremultiplied()
    };
    let gain_map = if image.frame_durations.len() > 1 {
        None
    } else {
        image.gain_map(ideal_size)
    };
    Ok(ImageDecoder_ImageData {
        first_frame: Some(Gfx_DecodedImageFrame {
            pixels: frame.share(image.color_space),
            gain_map: gain_map.map(GainMap::share),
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

/// The frames of an animation to send to a client.
pub struct DecodedFrames {
    pub frames: Vec<Gfx_DecodedImageFrame>,
    /// What the frames share the pixels of. They count against the memory budget for as long as these last.
    pub bitmaps: Vec<Bitmap>,
}

/// The frames of an animation that a client asks for, at 1/reduction_denominator of the size of the image.
pub struct FrameRequest {
    pub start_frame_index: u32,
    pub count: u32,
    pub reduction_denominator: u8,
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

    /// Decodes the frames and hands them to `send`. Frames that come before one that fails to decode, or before the
    /// client gives up on them, are given on their own. The decode counts against the budget until `send` returns.
    pub fn decode_frames(
        &self,
        request: FrameRequest,
        is_cancelled: &AtomicBool,
        memory_budget: &Arc<Budget>,
        send: impl FnOnce(Result<DecodedFrames, DecodeError>),
    ) {
        // The lock comes first. A decode that waits for it must not count as running.
        let mut image = self.image.lock().unwrap();
        memory_budget.charge_during(|| send(Self::decode_frames_of(&mut image, &self.data, &request, is_cancelled)));
    }

    fn decode_frames_of(
        image: &mut Option<OpenImage>,
        data: &EncodedImage,
        request: &FrameRequest,
        is_cancelled: &AtomicBool,
    ) -> Result<DecodedFrames, DecodeError> {
        let mut decoded = DecodedFrames {
            frames: Vec::new(),
            bitmaps: Vec::new(),
        };
        if is_cancelled.load(Ordering::Relaxed) {
            return Ok(decoded);
        }
        let image = match image {
            Some(image) => image,
            empty => empty.insert(OpenImage::open(data)?),
        };

        let start = request.start_frame_index as usize;
        let frame_count = image.frame_durations.len();
        if start >= frame_count {
            return Err(DecodeError("There is no such frame"));
        }
        for index in start..frame_count.min(start.saturating_add(request.count as usize)) {
            if is_cancelled.load(Ordering::Relaxed) {
                break;
            }
            let frame = image
                .frame(index, None)
                .and_then(|frame| frame.into_premultiplied().reduced(request.reduction_denominator));
            match frame {
                Ok(frame) => {
                    decoded.frames.push(Gfx_DecodedImageFrame {
                        pixels: frame.share(image.color_space.clone()),
                        gain_map: None,
                    });
                    decoded.bitmaps.push(frame);
                }
                Err(error) if decoded.frames.is_empty() => return Err(error),
                Err(_) => break,
            }
        }
        Ok(decoded)
    }
}
