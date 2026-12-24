/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! How the results of decoding go over IPC, as `Gfx` encodes and decodes them in C++. Only the ImageDecoder sends them,
//! and only C++ receives them.

use crate::bitmap::Bitmap;
use crate::image_decoder::GainMap;
use ak::Span;
use libipc_rust::cpp_connection::RawAttachment;
use libipc_rust::wire::{Decode, DecodeError, Decoder, Encode, EncodeError, Encoder};
use std::ffi::c_void;

/// `Gfx::BitmapSequence`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BitmapSequence(pub Vec<Bitmap>);

unsafe extern "C" {
    /// Encodes `Gfx::Bitmap`s as a `Gfx::BitmapSequence`, and calls `take` with the bytes and the raw attachments, which
    /// it hands over. Answers whether it did.
    fn ladybird_image_bitmaps_encode(
        bitmaps: Span<'_, *mut c_void>,
        context: *mut c_void,
        take: unsafe extern "C" fn(context: *mut c_void, bytes: Span<'_, u8>, attachments: Span<'_, RawAttachment>),
    ) -> bool;
}

unsafe extern "C" fn take_encoded(context: *mut c_void, bytes: Span<'_, u8>, attachments: Span<'_, RawAttachment>) {
    // SAFETY: The context is the encoder below.
    let encoder = unsafe { &mut *context.cast::<Encoder>() };
    encoder.append_bytes(bytes.as_slice());
    // SAFETY: C++ hands over each attachment.
    for attachment in unsafe { RawAttachment::take_all(attachments.as_slice()) } {
        encoder.append_attachment(attachment);
    }
}

impl Encode for BitmapSequence {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        let bitmaps: Vec<*mut c_void> = self.0.iter().map(Bitmap::as_raw).collect();
        // SAFETY: The bitmaps are live, and the callback gets the encoder that it expects.
        let was_encoded =
            unsafe { ladybird_image_bitmaps_encode(Span::new(&bitmaps), (&raw mut *encoder).cast(), take_encoded) };
        if was_encoded {
            Ok(())
        } else {
            Err(EncodeError::InvalidValue("bitmaps"))
        }
    }
}

impl Encode for GainMap {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        encoder.encode(&self.metadata)?;
        encoder.encode(&BitmapSequence(vec![self.image.clone()]))
    }
}

const ONLY_SENT: DecodeError = DecodeError::InvalidValue("a decoded image sent to the ImageDecoder");

impl Decode for BitmapSequence {
    fn decode(_: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        Err(ONLY_SENT)
    }
}

impl Decode for GainMap {
    fn decode(_: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        Err(ONLY_SENT)
    }
}
