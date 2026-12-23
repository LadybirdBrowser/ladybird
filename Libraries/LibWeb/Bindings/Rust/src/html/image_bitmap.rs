/*
 * Copyright (c) 2024, Lucas Chollet <lucas.chollet@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#imagebitmap

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use std::borrow::Cow;

use ak::Utf16String;
use libgfx_rust::image_frame::ImageFrameHandle;
use libjs_rust::api::{Gc, Realm, Trace, Vm};
use libweb_rust::dom::bindings::HookException;

use crate::bindings::conversions::CppInterface;
use crate::bindings::dom_node::hook_exception_in_realm;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::structured_data::{
    Serializable, SerializationReader, SerializationWriter, TransferDataReader, TransferDataWriter, Transferable,
};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};
use crate::file_api::blob::AnyBlob;
use crate::html::image_data::ImageData;
use crate::html::offscreen_canvas::OffscreenCanvas;
use crate::html::predefined_color_space::PredefinedColorSpace;
use crate::web_codecs::video_frame::VideoFrame;

/// The Gfx::ColorSpace of a frame as Libraries/LibWeb/HTML/ImageBitmap.cpp hands it over and reads it, with the bytes
/// of an ICC profile that borrow from the frame or from the caller.
#[derive(Clone, Copy)]
#[repr(C)]
struct FrameColorSpace {
    kind: u8,
    color_primaries: u8,
    transfer_characteristics: u8,
    maximum_content_light_level: f32,
    icc_profile: *const u8,
    icc_profile_size: usize,
}

impl FrameColorSpace {
    const SRGB: Self = Self {
        kind: COLOR_SPACE_KIND_SRGB,
        color_primaries: 0,
        transfer_characteristics: 0,
        maximum_content_light_level: 0.0,
        icc_profile: core::ptr::null(),
        icc_profile_size: 0,
    };
}

/// The bitmap data that Libraries/LibWeb/HTML/ImageBitmap.cpp creates a frame from, with bytes that borrow from the
/// caller.
#[repr(C)]
struct FramePixels {
    width: i32,
    height: i32,
    pitch: u64,
    format: i32,
    alpha_type: i32,
    data: *const u8,
    data_size: usize,
    color_space: FrameColorSpace,
}

unsafe extern "C" {
    // Defined in Libraries/LibWeb/HTML/ImageBitmap.cpp, which encodes and decodes the pixels of a transferred
    // frame. A frame that it hands over is a Gfx::DecodedImageFrame allocated with new, or null for none.
    fn web_image_bitmap_frame_color_space(frame: *const c_void, color_space: &mut FrameColorSpace);
    fn web_image_bitmap_create_frame(
        exception: *mut HookException,
        pixels: &FramePixels,
        out_frame: &mut *mut c_void,
    ) -> bool;
    fn web_image_bitmap_copy_to_shared_pixels(
        image_bitmap_pixels: *mut c_void,
        frame: *const c_void,
        buffer_index: &mut u32,
        offset: &mut u64,
    ) -> bool;
    fn web_image_bitmap_create_frame_from_shared_pixels(
        exception: *mut HookException,
        data_holder: *mut c_void,
        buffer_index: u32,
        offset: u64,
        pixels: &FramePixels,
        out_frame: &mut *mut c_void,
    ) -> bool;
}

/// Runs steps of LibWeb that create a frame, which store what they throw in a hook exception slot, and throws what they
/// stored in the realm.
fn run_frame_steps(realm: Gc<Realm>, steps: impl FnOnce(*mut HookException) -> bool) -> WebIdlResult<()> {
    let mut exception = HookException::new();
    if steps(&raw mut exception) {
        return Ok(());
    }
    Err(hook_exception_in_realm(realm, &mut exception))
}

/// The bitmap data of an ImageBitmap: an image frame, which has the bitmap and keeps its id, so that each drawing of
/// the ImageBitmap names the same image.
struct BitmapData {
    frame: ImageFrameHandle,
}

impl BitmapData {
    fn new(frame: ImageFrameHandle) -> Self {
        Self { frame }
    }

    /// The bitmap data that C++ hands over, if any.
    ///
    /// # Safety
    ///
    /// `frame` must be a Gfx::DecodedImageFrame that C++ allocated with new for this, or null.
    unsafe fn from_handed_over_frame(frame: *mut c_void) -> Option<Self> {
        // SAFETY: The caller hands over a frame that C++ allocated with new, which nothing uses after this.
        (!frame.is_null()).then(|| Self::new(unsafe { ImageFrameHandle::adopt(frame) }))
    }
}

const BITMAP_KIND_NONE: u8 = 0;
const BITMAP_KIND_SRGB: u8 = 1;
const BITMAP_KIND_WITH_COLOR_SPACE: u8 = 2;

const COLOR_SPACE_KIND_SRGB: u8 = 0;
const COLOR_SPACE_KIND_CICP: u8 = 1;
const COLOR_SPACE_KIND_ICC_PROFILE: u8 = 2;
const COLOR_SPACE_KIND_CICP_WITH_PEAK: u8 = 3;

// NB: These are the values of Media::ColorPrimaries and Media::TransferCharacteristics.
const COLOR_PRIMARIES_BT709: u8 = 1;
const COLOR_PRIMARIES_SMPTE432: u8 = 12;
const TRANSFER_CHARACTERISTICS_LINEAR: u8 = 8;
const TRANSFER_CHARACTERISTICS_SRGB: u8 = 13;

const BITMAP_FORMAT_BGRA8888: i32 = 2;
const BITMAP_FORMAT_RGBA8888: i32 = 4;
const ALPHA_TYPE_PREMULTIPLIED: i32 = 0;
const ALPHA_TYPE_UNPREMULTIPLIED: i32 = 1;

const BITMAP_FORMATS: [(i32, &[u8]); 4] = [(1, b"BGRx8888"), (2, b"BGRA8888"), (3, b"RGBx8888"), (4, b"RGBA8888")];

const ALPHA_TYPES: [(i32, &[u8]); 2] = [(0, b"premultiplied"), (1, b"unpremultiplied")];

/// Writes a value of Gfx as a record holds one: by its identifier in a storage record, and by its underlying value in
/// one for IPC.
fn serialize_enumeration(serialized: &mut SerializationWriter, values: &[(i32, &[u8])], value: i32, for_storage: bool) {
    if !for_storage {
        serialized.write_i32(value);
        return;
    }
    let (_, identifier) = values
        .iter()
        .find(|(underlying_value, _)| *underlying_value == value)
        .expect("a bitmap has a format and an alpha type that a record holds");
    serialized.write_utf16_string(&Utf16String::from_ascii(identifier));
}

/// Reads what serialize_enumeration() writes, which throws a "DataCloneError" DOMException with the message of an
/// invalid underlying value or of an unknown identifier for one that it does not know.
fn deserialize_enumeration(
    serialized: &mut SerializationReader,
    values: &[(i32, &[u8])],
    invalid_message: &str,
    unknown_message: &str,
) -> WebIdlResult<i32> {
    if !serialized.is_for_storage() {
        let value = serialized.read_i32()?;
        if !values.iter().any(|(underlying_value, _)| *underlying_value == value) {
            return Err(Exception::dom("DataCloneError", invalid_message));
        }
        return Ok(value);
    }
    let identifier = serialized.read_utf16_string()?;
    values
        .iter()
        .find(|(_, value_identifier)| identifier == Utf16String::from_ascii(value_identifier))
        .map(|(value, _)| *value)
        .ok_or_else(|| Exception::dom("DataCloneError", unknown_message))
}

/// The color space of the frame, with bytes that borrow from it.
fn frame_color_space(frame: &ImageFrameHandle) -> FrameColorSpace {
    let mut color_space = FrameColorSpace::SRGB;
    // SAFETY: The handle keeps the frame live.
    unsafe { web_image_bitmap_frame_color_space(frame.as_raw(), &mut color_space) };
    color_space
}

pub(crate) fn frame_is_srgb(frame: &ImageFrameHandle) -> bool {
    let color = frame_color_space(frame);
    color.kind == COLOR_SPACE_KIND_SRGB
        || (color.kind == COLOR_SPACE_KIND_CICP
            && color.color_primaries == COLOR_PRIMARIES_BT709
            && color.transfer_characteristics == TRANSFER_CHARACTERISTICS_SRGB)
}

/// The pixels of the frame in rows `minimum_pitch()` bytes apart, so that what is written does not depend on how far
/// apart the memory of this machine places them. They borrow from the frame unless its rows are farther apart.
fn tightly_packed_frame_bytes(frame: &ImageFrameHandle) -> Cow<'_, [u8]> {
    // SAFETY: The handle keeps the pixels mapped, and nothing writes to the pixels of a frame.
    let bytes = unsafe { ak::slice_from_raw_parts(frame.pixels().as_ptr(), frame.size_in_bytes()) };
    let row_size = frame.minimum_pitch();
    if frame.pitch() == row_size {
        return Cow::Borrowed(bytes);
    }
    let rows = bytes.chunks_exact(frame.pitch());
    let mut tightly_packed_bytes = Vec::with_capacity(rows.len() * row_size);
    for row in rows {
        tightly_packed_bytes.extend_from_slice(&row[..row_size]);
    }
    Cow::Owned(tightly_packed_bytes)
}

/// Writes a copy of the bitmap data of the frame, or that there is none.
fn serialize_bitmap_data(serialized: &mut SerializationWriter, frame: Option<&ImageFrameHandle>, for_storage: bool) {
    let Some(frame) = frame else {
        serialized.write_u8(BITMAP_KIND_NONE);
        return;
    };
    let color_space = frame_color_space(frame);

    let has_color_space = color_space.kind != COLOR_SPACE_KIND_SRGB;
    serialized.write_u8(if has_color_space {
        BITMAP_KIND_WITH_COLOR_SPACE
    } else {
        BITMAP_KIND_SRGB
    });
    serialized.write_i32(frame.width());
    serialized.write_i32(frame.height());
    serialized.write_u64(frame.minimum_pitch() as u64);
    serialize_enumeration(serialized, &BITMAP_FORMATS, frame.bitmap_format_value(), for_storage);
    serialize_enumeration(serialized, &ALPHA_TYPES, frame.alpha_type_value(), for_storage);
    serialized.write_bytes(&tightly_packed_frame_bytes(frame));
    if !has_color_space {
        return;
    }
    if color_space.kind == COLOR_SPACE_KIND_CICP {
        let has_peak = color_space.maximum_content_light_level > 0.0;
        serialized.write_u8(if has_peak {
            COLOR_SPACE_KIND_CICP_WITH_PEAK
        } else {
            COLOR_SPACE_KIND_CICP
        });
        serialized.write_u8(color_space.color_primaries);
        serialized.write_u8(color_space.transfer_characteristics);
        if has_peak {
            serialized.write_u32(color_space.maximum_content_light_level.to_bits());
        }
    } else {
        serialized.write_u8(color_space.kind);
        // SAFETY: The bytes borrow from the frame, which lives for the call.
        serialized
            .write_bytes(unsafe { ak::slice_from_raw_parts(color_space.icc_profile, color_space.icc_profile_size) });
    }
}

fn write_transferred_color_space(data_holder: &mut TransferDataWriter, color_space: &FrameColorSpace) {
    data_holder.write(&color_space.kind);
    if color_space.kind == COLOR_SPACE_KIND_CICP {
        data_holder.write(&color_space.color_primaries);
        data_holder.write(&color_space.transfer_characteristics);
        data_holder.write(&color_space.maximum_content_light_level);
    } else if color_space.kind == COLOR_SPACE_KIND_ICC_PROFILE {
        // SAFETY: The bytes borrow from the frame, which lives for the call.
        data_holder.write(unsafe { ak::slice_from_raw_parts(color_space.icc_profile, color_space.icc_profile_size) });
    }
}

/// Writes the bitmap data of the frame, or that there is none, to the data holder of a transfer: its pixels go to the
/// shared memory of the transfer if there is room for them there, and inline otherwise.
fn write_transferred_bitmap_data(data_holder: &mut TransferDataWriter, frame: Option<&ImageFrameHandle>) {
    let (mut buffer_index, mut offset) = (0, 0);
    // SAFETY: The pixels are lent for the steps, and the handle keeps the frame live.
    let in_shared_pixels = frame.is_some_and(|frame| unsafe {
        web_image_bitmap_copy_to_shared_pixels(
            data_holder.image_bitmap_pixels_as_raw(),
            frame.as_raw(),
            &mut buffer_index,
            &mut offset,
        )
    });
    data_holder.write_bool(in_shared_pixels);
    let Some(frame) = frame else {
        data_holder.write(&BITMAP_KIND_NONE);
        return;
    };
    let color_space = frame_color_space(frame);
    if in_shared_pixels {
        data_holder.write(&buffer_index);
        data_holder.write(&offset);
        data_holder.write(&frame.width());
        data_holder.write(&frame.height());
        data_holder.write(&frame.bitmap_format_value());
        data_holder.write(&frame.alpha_type_value());
        write_transferred_color_space(data_holder, &color_space);
        return;
    }
    let has_color_space = color_space.kind != COLOR_SPACE_KIND_SRGB;
    data_holder.write(&if has_color_space {
        BITMAP_KIND_WITH_COLOR_SPACE
    } else {
        BITMAP_KIND_SRGB
    });
    data_holder.write(&frame.width());
    data_holder.write(&frame.height());
    data_holder.write(&(frame.minimum_pitch() as u64));
    data_holder.write(&frame.bitmap_format_value());
    data_holder.write(&frame.alpha_type_value());
    data_holder.write(&*tightly_packed_frame_bytes(frame));
    if has_color_space {
        write_transferred_color_space(data_holder, &color_space);
    }
}

/// Reads what write_transferred_color_space() writes into the pixels.
fn read_transferred_color_space(
    data_holder: &mut TransferDataReader,
    color_space: &mut FrameColorSpace,
) -> WebIdlResult<()> {
    color_space.kind = data_holder.read()?;
    match color_space.kind {
        COLOR_SPACE_KIND_SRGB => {}
        COLOR_SPACE_KIND_CICP => {
            color_space.color_primaries = data_holder.read()?;
            color_space.transfer_characteristics = data_holder.read()?;
            color_space.maximum_content_light_level = data_holder.read()?;
        }
        COLOR_SPACE_KIND_ICC_PROFILE => {
            let icc_profile = data_holder.read_bytes()?;
            color_space.icc_profile = icc_profile.as_ptr();
            color_space.icc_profile_size = icc_profile.len();
        }
        _ => return Err(Exception::dom("DataCloneError", "Invalid ImageBitmap color space")),
    }
    Ok(())
}

/// Reads what write_transferred_bitmap_data() writes, and creates the bitmap data in the realm of the data holder.
fn read_transferred_bitmap_data(data_holder: &mut TransferDataReader) -> WebIdlResult<Option<BitmapData>> {
    let realm = data_holder.realm();
    let in_shared_pixels = data_holder.read_bool()?;
    let mut pixels = FramePixels {
        width: 0,
        height: 0,
        pitch: 0,
        format: 0,
        alpha_type: 0,
        data: core::ptr::null(),
        data_size: 0,
        color_space: FrameColorSpace::SRGB,
    };
    let mut frame = core::ptr::null_mut();
    if in_shared_pixels {
        let buffer_index = data_holder.read::<u32>()?;
        let offset = data_holder.read::<u64>()?;
        pixels.width = data_holder.read()?;
        pixels.height = data_holder.read()?;
        pixels.format = data_holder.read()?;
        pixels.alpha_type = data_holder.read()?;
        read_transferred_color_space(data_holder, &mut pixels.color_space)?;
        let shared_pixels = data_holder.shared_pixels_as_raw()?;
        // SAFETY: The data holder is lent for the steps, and the call borrows the bytes.
        run_frame_steps(realm, |exception| unsafe {
            web_image_bitmap_create_frame_from_shared_pixels(
                exception,
                shared_pixels,
                buffer_index,
                offset,
                &pixels,
                &mut frame,
            )
        })?;
    } else {
        let kind = data_holder.read::<u8>()?;
        if kind == BITMAP_KIND_NONE {
            return Ok(None);
        }
        if kind != BITMAP_KIND_SRGB && kind != BITMAP_KIND_WITH_COLOR_SPACE {
            return Err(Exception::dom("DataCloneError", "Invalid ImageBitmap bitmap data"));
        }
        pixels.width = data_holder.read()?;
        pixels.height = data_holder.read()?;
        pixels.pitch = data_holder.read()?;
        pixels.format = data_holder.read()?;
        pixels.alpha_type = data_holder.read()?;
        let data = data_holder.read_bytes()?;
        pixels.data = data.as_ptr();
        pixels.data_size = data.len();
        if kind == BITMAP_KIND_WITH_COLOR_SPACE {
            read_transferred_color_space(data_holder, &mut pixels.color_space)?;
        }
        // SAFETY: The call borrows the bytes.
        run_frame_steps(realm, |exception| unsafe {
            web_image_bitmap_create_frame(exception, &pixels, &mut frame)
        })?;
    }
    // SAFETY: C++ hands over the frame it created.
    Ok(unsafe { BitmapData::from_handed_over_frame(frame) })
}

/// Reads what serialize_bitmap_data() writes, and creates the bitmap data in the realm of the call context.
fn deserialize_bitmap_data(
    cx: &BrandedCallContext<'_>,
    serialized: &mut SerializationReader,
) -> WebIdlResult<Option<BitmapData>> {
    let kind = serialized.read_u8()?;
    if kind == BITMAP_KIND_NONE {
        return Ok(None);
    }
    if kind != BITMAP_KIND_SRGB && kind != BITMAP_KIND_WITH_COLOR_SPACE {
        return Err(Exception::dom("DataCloneError", "Invalid ImageBitmap bitmap data"));
    }
    let width = serialized.read_i32()?;
    let height = serialized.read_i32()?;
    let pitch = serialized.read_u64()?;
    let format = deserialize_enumeration(
        serialized,
        &BITMAP_FORMATS,
        "Invalid structured serialize bitmap format",
        "Unknown structured serialize bitmap format",
    )?;
    let alpha_type = deserialize_enumeration(
        serialized,
        &ALPHA_TYPES,
        "Invalid structured serialize alpha type",
        "Unknown structured serialize alpha type",
    )?;
    let data = serialized.read_borrowed_bytes()?;

    let mut color_space = FrameColorSpace::SRGB;
    if kind == BITMAP_KIND_WITH_COLOR_SPACE {
        let color_space_kind = serialized.read_u8()?;
        match color_space_kind {
            COLOR_SPACE_KIND_SRGB => {}
            COLOR_SPACE_KIND_CICP | COLOR_SPACE_KIND_CICP_WITH_PEAK => {
                color_space.kind = COLOR_SPACE_KIND_CICP;
                color_space.color_primaries = serialized.read_u8()?;
                color_space.transfer_characteristics = serialized.read_u8()?;
                if color_space_kind == COLOR_SPACE_KIND_CICP_WITH_PEAK {
                    color_space.maximum_content_light_level = f32::from_bits(serialized.read_u32()?);
                }
            }
            COLOR_SPACE_KIND_ICC_PROFILE => {
                let icc_profile = serialized.read_borrowed_bytes()?;
                color_space.kind = COLOR_SPACE_KIND_ICC_PROFILE;
                color_space.icc_profile = icc_profile.as_ptr();
                color_space.icc_profile_size = icc_profile.len();
            }
            _ => return Err(Exception::dom("DataCloneError", "Invalid ImageBitmap color space")),
        }
    }

    let pixels = FramePixels {
        width,
        height,
        pitch,
        format,
        alpha_type,
        data: data.as_ptr(),
        data_size: data.len(),
        color_space,
    };
    let mut frame = core::ptr::null_mut();
    let realm = cx.realm();
    // SAFETY: The call borrows the bytes.
    run_frame_steps(realm, |exception| unsafe {
        web_image_bitmap_create_frame(exception, &pixels, &mut frame)
    })?;
    // SAFETY: C++ hands over the frame it created.
    Ok(unsafe { BitmapData::from_handed_over_frame(frame) })
}

/// Borrowed pixels to copy a rectangle of, with how to interpret them.
pub(crate) struct PixelView<'a> {
    bytes: &'a [u8],
    width: i32,
    height: i32,
    pitch: usize,
    format: i32,
    alpha_type: i32,
    color_space: FrameColorSpace,
}

impl<'a> PixelView<'a> {
    /// The pixels of the frame's bitmap.
    pub(crate) fn of_frame(frame: &'a ImageFrameHandle) -> Self {
        Self {
            // SAFETY: The handle keeps the pixels mapped, and nothing writes to the pixels of a frame.
            bytes: unsafe { ak::slice_from_raw_parts(frame.pixels().as_ptr(), frame.size_in_bytes()) },
            width: frame.width(),
            height: frame.height(),
            pitch: frame.pitch(),
            format: frame.bitmap_format_value(),
            alpha_type: frame.alpha_type_value(),
            color_space: frame_color_space(frame),
        }
    }

    /// The pixels of an ImageData, which are `width` × `height` unpremultiplied RGBA8888 pixels in rows that are
    /// tightly packed, in the color space.
    pub(crate) fn of_image_data(bytes: &'a [u8], width: i32, height: i32, color_space: PredefinedColorSpace) -> Self {
        let pitch = to_usize(width) * BYTES_PER_PIXEL;
        assert!(
            bytes.len() >= pitch * to_usize(height),
            "an ImageData has room for its pixels"
        );
        // NB: These are the coding-independent code points of the predefined color spaces, in which a canvas puts
        //     the pixels of an ImageData.
        let cicp = |color_primaries, transfer_characteristics| FrameColorSpace {
            kind: COLOR_SPACE_KIND_CICP,
            color_primaries,
            transfer_characteristics,
            ..FrameColorSpace::SRGB
        };
        let color_space = match color_space {
            PredefinedColorSpace::Srgb => FrameColorSpace::SRGB,
            PredefinedColorSpace::SrgbLinear => cicp(COLOR_PRIMARIES_BT709, TRANSFER_CHARACTERISTICS_LINEAR),
            PredefinedColorSpace::DisplayP3 => cicp(COLOR_PRIMARIES_SMPTE432, TRANSFER_CHARACTERISTICS_SRGB),
            PredefinedColorSpace::DisplayP3Linear => cicp(COLOR_PRIMARIES_SMPTE432, TRANSFER_CHARACTERISTICS_LINEAR),
        };
        Self {
            bytes,
            width,
            height,
            pitch,
            format: BITMAP_FORMAT_RGBA8888,
            alpha_type: ALPHA_TYPE_UNPREMULTIPLIED,
            color_space,
        }
    }

    pub(crate) fn width(&self) -> i32 {
        self.width
    }

    pub(crate) fn height(&self) -> i32 {
        self.height
    }
}

/// A frame of a copy of the rectangle of the pixels, with transparent black where the rectangle is outside of them,
/// flipped vertically if `flip`, and in the color space of the pixels or in sRGB if `in_srgb`. Returns None if a
/// bitmap of the rectangle's size cannot be made.
pub(crate) fn copy_of_pixels(
    realm: Gc<Realm>,
    source: &PixelView,
    (x, y, width, height): (i32, i32, i32, i32),
    flip: bool,
    in_srgb: bool,
    premultiply_alpha: bool,
) -> Option<ImageFrameHandle> {
    // AD-HOC: A bitmap is at most 65535 pixels wide and high, and has fewer than 2^31 bytes.
    if !(1..=0xffff).contains(&width) || !(1..=0xffff).contains(&height) {
        return None;
    }
    let row_size = to_usize(width) * BYTES_PER_PIXEL;
    let size = row_size
        .checked_mul(to_usize(height))
        .filter(|&size| size <= i32::MAX as usize)?;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(size).ok()?;
    bytes.resize(size, 0u8);

    let alpha_type = if premultiply_alpha {
        ALPHA_TYPE_PREMULTIPLIED
    } else {
        ALPHA_TYPE_UNPREMULTIPLIED
    };
    let left = i64::from(x).clamp(0, i64::from(source.width));
    let right = (i64::from(x) + i64::from(width)).clamp(0, i64::from(source.width));
    for row in 0..i64::from(height) {
        let source_row = i64::from(y) + row;
        if left >= right || source_row < 0 || source_row >= i64::from(source.height) {
            continue;
        }
        let destination_row = if flip { i64::from(height) - 1 - row } else { row };
        let source_start = source_row as usize * source.pitch + left as usize * BYTES_PER_PIXEL;
        let length = (right - left) as usize * BYTES_PER_PIXEL;
        let destination_start = destination_row as usize * row_size + (left - i64::from(x)) as usize * BYTES_PER_PIXEL;
        let destination = &mut bytes[destination_start..destination_start + length];
        destination.copy_from_slice(&source.bytes[source_start..source_start + length]);
        if source.alpha_type != alpha_type && matches!(source.format, BITMAP_FORMAT_BGRA8888 | BITMAP_FORMAT_RGBA8888) {
            for pixel in destination.as_chunks_mut::<BYTES_PER_PIXEL>().0 {
                let alpha = u16::from(pixel[3]);
                if alpha == 255 {
                    continue;
                }
                if alpha == 0 {
                    pixel[..3].fill(0);
                    continue;
                }
                for component in &mut pixel[..3] {
                    let value = u16::from(*component);
                    *component = if premultiply_alpha {
                        ((value * alpha + 127) / 255) as u8
                    } else {
                        ((value * 255 + alpha / 2) / alpha).min(255) as u8
                    };
                }
            }
        }
    }

    let pixels = FramePixels {
        width,
        height,
        pitch: row_size as u64,
        format: source.format,
        alpha_type,
        data: bytes.as_ptr(),
        data_size: bytes.len(),
        color_space: if in_srgb {
            FrameColorSpace::SRGB
        } else {
            source.color_space
        },
    };
    let mut copy = core::ptr::null_mut();
    // SAFETY: The call borrows the bytes, and the color space borrows from the source, which outlives it.
    run_frame_steps(realm, |exception| unsafe {
        web_image_bitmap_create_frame(exception, &pixels, &mut copy)
    })
    .ok()?;
    // SAFETY: C++ hands over the frame it created.
    (!copy.is_null()).then(|| unsafe { ImageFrameHandle::adopt(copy) })
}

const BYTES_PER_PIXEL: usize = 4;

fn to_usize(value: i32) -> usize {
    usize::try_from(value).expect("the value is not negative")
}

/// https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#imagebitmapsource
pub(crate) enum ImageBitmapSource {
    HTMLImageElement(CppInterface),
    SVGImageElement(CppInterface),
    HTMLVideoElement(CppInterface),
    HTMLCanvasElement(CppInterface),
    ImageBitmap(Ref<ImageBitmap>),
    OffscreenCanvas(Ref<OffscreenCanvas>),
    VideoFrame(Ref<VideoFrame>),
    Blob(AnyBlob),
    ImageData(Ref<ImageData>),
}

/// https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#imageorientation
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ImageOrientation {
    FromImage,
    FlipY,
    /// INTEROP: Other browsers still accept the legacy "none" orientation.
    None,
}

/// https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#premultiplyalpha
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PremultiplyAlpha {
    None,
    Premultiply,
    Default,
}

/// https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#colorspaceconversion
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ColorSpaceConversion {
    None,
    Default,
}

/// https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#resizequality
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ResizeQuality {
    Pixelated,
    Low,
    Medium,
    High,
}

/// https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#imagebitmapoptions
#[derive(Clone, Copy)]
pub(crate) struct ImageBitmapOptions {
    pub(crate) color_space_conversion: ColorSpaceConversion,
    pub(crate) image_orientation: ImageOrientation,
    pub(crate) premultiply_alpha: PremultiplyAlpha,
    pub(crate) resize_height: Option<u32>,
    pub(crate) resize_quality: ResizeQuality,
    pub(crate) resize_width: Option<u32>,
}

#[derive(Trace)]
pub(crate) struct ImageBitmap {
    /// The bitmap data, which close() and the transfer steps unset.
    #[gc(untraced)]
    bitmap: RefCell<Option<BitmapData>>,
    /// The size of the bitmap data the ImageBitmap was created with, in CSS pixels.
    #[gc(untraced)]
    width: u32,
    #[gc(untraced)]
    height: u32,
    #[gc(untraced)]
    detached: Cell<bool>,
    /// An ImageBitmap object's bitmap has an origin-clean flag, which indicates whether the bitmap is tainted by
    /// content from a different origin. The flag is initially set to true and may be changed to false by the steps of
    /// createImageBitmap().
    #[gc(untraced)]
    origin_clean: Cell<bool>,
}

impl Wrappable for ImageBitmap {
    const OWNS_EXTERNAL_MEMORY: bool = true;

    fn external_memory_size(&self) -> usize {
        // NB: LibGC asks while it sweeps, when nothing borrows the bitmap data mutably.
        self.bitmap
            .try_borrow()
            .ok()
            .and_then(|bitmap| bitmap.as_ref().map(|bitmap| bitmap.frame.size_in_bytes()))
            .unwrap_or(0)
    }
}

impl ImageBitmap {
    fn new(bitmap: Option<BitmapData>) -> Self {
        let (width, height) = bitmap.as_ref().map_or((0, 0), |bitmap| {
            (
                u32::try_from(bitmap.frame.width()).expect("a bitmap has a width"),
                u32::try_from(bitmap.frame.height()).expect("a bitmap has a height"),
            )
        });
        Self {
            bitmap: RefCell::new(bitmap),
            width,
            height,
            detached: Cell::new(false),
            origin_clean: Cell::new(true),
        }
    }

    /// A new ImageBitmap whose bitmap data is the frame, or that has none.
    pub(crate) fn create(vm: &Vm, frame: Option<ImageFrameHandle>) -> Ref<Self> {
        allocate(vm, |_| Self::new(frame.map(BitmapData::new)))
    }

    /// The frame of the bitmap data, unless the ImageBitmap has none, as when it is closed or transferred.
    pub(crate) fn frame(&self) -> Option<ImageFrameHandle> {
        self.bitmap.borrow().as_ref().map(|bitmap| bitmap.frame.clone())
    }

    /// The raw frame of the bitmap data, which stays valid until the bitmap data is unset.
    pub(crate) fn raw_frame(&self) -> *const c_void {
        self.bitmap
            .borrow()
            .as_ref()
            .map_or(core::ptr::null(), |bitmap| bitmap.frame.as_raw())
    }

    pub(crate) fn is_detached(&self) -> bool {
        self.detached.get()
    }

    /// https://html.spec.whatwg.org/multipage/canvas.html#concept-canvas-origin-clean
    pub(crate) fn origin_clean(&self) -> bool {
        self.origin_clean.get()
    }

    pub(crate) fn set_origin_clean(&self, origin_clean: bool) {
        self.origin_clean.set(origin_clean);
    }

    /// https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#dom-imagebitmap-width
    pub(crate) fn width(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        Ok(self.width_of_bitmap())
    }

    /// https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#dom-imagebitmap-height
    pub(crate) fn height(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        Ok(self.height_of_bitmap())
    }

    pub(crate) fn width_of_bitmap(&self) -> u32 {
        // 1. If this's [[Detached]] internal slot's value is true, then return 0.
        if self.detached.get() {
            return 0;
        }
        // 2. Return this's width, in CSS pixels.
        self.width
    }

    pub(crate) fn height_of_bitmap(&self) -> u32 {
        // 1. If this's [[Detached]] internal slot's value is true, then return 0.
        if self.detached.get() {
            return 0;
        }
        // 2. Return this's height, in CSS pixels.
        self.height
    }

    /// https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#dom-imagebitmap-close
    pub(crate) fn close(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        self.close_bitmap();
        Ok(())
    }

    pub(crate) fn close_bitmap(&self) {
        // 1. Set this's [[Detached]] internal slot value to true.
        self.detached.set(true);

        // 2. Unset this's bitmap data.
        self.bitmap.replace(None);
    }
}

impl Serializable for ImageBitmap {
    /// https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#the-imagebitmap-interface:serialization-steps
    fn serialization_steps(
        &self,
        _: &BrandedCallContext<'_>,
        serialized: &mut SerializationWriter,
        for_storage: bool,
    ) -> WebIdlResult<()> {
        // 1. If value's origin-clean flag is not set, then throw a "DataCloneError" DOMException.
        if !self.origin_clean.get() {
            return Err(Exception::dom(
                "DataCloneError",
                "Cannot serialize an ImageBitmap that is not origin-clean",
            ));
        }

        // 2. Set serialized.[[BitmapData]] to a copy of value's bitmap data.
        serialize_bitmap_data(serialized, self.frame().as_ref(), for_storage);

        Ok(())
    }

    /// https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#the-imagebitmap-interface:deserialization-steps
    fn deserialization_steps(cx: &BrandedCallContext<'_>, serialized: &mut SerializationReader) -> WebIdlResult<Self> {
        // 1. Set value's bitmap data to serialized.[[BitmapData]].
        Ok(Self::new(deserialize_bitmap_data(cx, serialized)?))
    }
}

impl Transferable for ImageBitmap {
    fn detached(&self) -> &Cell<bool> {
        &self.detached
    }

    /// https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#the-imagebitmap-interface:transfer-steps
    fn transfer_steps(
        this: &Ref<Self>,
        _: &BrandedCallContext<'_>,
        data_holder: &mut TransferDataWriter,
    ) -> WebIdlResult<()> {
        // 1. If value's origin-clean flag is not set, then throw a "DataCloneError" DOMException.
        if !this.origin_clean.get() {
            return Err(Exception::dom(
                "DataCloneError",
                "Cannot transfer an ImageBitmap that is not origin-clean",
            ));
        }

        // 2. Set dataHolder.[[BitmapData]] to value's bitmap data.
        write_transferred_bitmap_data(data_holder, this.frame().as_ref());

        // 3. Unset value's bitmap data.
        this.bitmap.replace(None);

        Ok(())
    }

    /// https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#the-imagebitmap-interface:transfer-receiving-steps
    fn transfer_receiving_steps(
        cx: &BrandedCallContext<'_>,
        data_holder: &mut TransferDataReader,
    ) -> WebIdlResult<Ref<Self>> {
        // 1. Set value's bitmap data to dataHolder.[[BitmapData]].
        let bitmap_data = read_transferred_bitmap_data(data_holder)?;
        Ok(allocate(cx.vm(), |_| Self::new(bitmap_data)))
    }
}
