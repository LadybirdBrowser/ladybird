/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The SPA pods that a stream offers PipeWire and reads back: the formats of video that it takes, how it wants its
//! buffers and their metadata laid out, and the format that it is given. PipeWire's headers build and parse pods with
//! macros and inline functions, so this writes and reads their bytes itself, as `<spa/pod/pod.h>` lays them out: each
//! pod is its size and type, as 32-bit numbers, and then its body, padded to 8 bytes.

use crate::pixels::ChannelOrder;
use libmedia_rust::gfx::Size;
use libmedia_rust::limits::MAX_VIDEO_FRAME_DIMENSION;
use std::ffi::c_void;

// The numbers of <spa/utils/type.h>, <spa/param/param.h>, <spa/param/format.h>, <spa/param/video/raw.h>,
// <spa/param/buffers.h>, <spa/buffer/meta.h> and <spa/buffer/buffer.h>.
const TYPE_ID: u32 = 3;
const TYPE_INT: u32 = 4;
const TYPE_RECTANGLE: u32 = 10;
const TYPE_FRACTION: u32 = 11;
const TYPE_OBJECT: u32 = 15;
const TYPE_CHOICE: u32 = 19;
const TYPE_OBJECT_FORMAT: u32 = 0x40003;
const TYPE_OBJECT_PARAM_BUFFERS: u32 = 0x40004;
const TYPE_OBJECT_PARAM_META: u32 = 0x40005;
const CHOICE_NONE: u32 = 0;
const CHOICE_RANGE: u32 = 1;
const CHOICE_ENUM: u32 = 3;
const CHOICE_FLAGS: u32 = 4;
pub const PARAM_ENUM_FORMAT: u32 = 3;
pub const PARAM_FORMAT: u32 = 4;
const PARAM_BUFFERS: u32 = 5;
const PARAM_META: u32 = 6;
const FORMAT_MEDIA_TYPE: u32 = 1;
const FORMAT_MEDIA_SUBTYPE: u32 = 2;
const FORMAT_VIDEO_FORMAT: u32 = 0x20001;
const FORMAT_VIDEO_MODIFIER: u32 = 0x20002;
const FORMAT_VIDEO_SIZE: u32 = 0x20003;
const FORMAT_VIDEO_FRAMERATE: u32 = 0x20004;
const FORMAT_VIDEO_MAX_FRAMERATE: u32 = 0x20005;
const MEDIA_TYPE_VIDEO: u32 = 2;
const MEDIA_SUBTYPE_RAW: u32 = 1;
pub const VIDEO_FORMAT_RGBX: u32 = 7;
pub const VIDEO_FORMAT_BGRX: u32 = 8;
pub const VIDEO_FORMAT_RGBA: u32 = 11;
pub const VIDEO_FORMAT_BGRA: u32 = 12;
const PARAM_BUFFERS_BLOCKS: u32 = 2;
const PARAM_BUFFERS_DATA_TYPE: u32 = 6;
const PARAM_META_TYPE: u32 = 1;
const PARAM_META_SIZE: u32 = 2;
pub const META_HEADER: u32 = 1;
pub const META_VIDEO_CROP: u32 = 2;
const DATA_MEM_PTR: u32 = 1;
const DATA_MEM_FD: u32 = 2;
/// The size of `struct spa_meta_header`.
pub const META_HEADER_SIZE: u32 = 32;
/// The size of `struct spa_meta_region`.
pub const META_REGION_SIZE: u32 = 16;

/// The size of a source that the stream suggests, which the desktop replaces with the size of the source.
const SUGGESTED_SOURCE_SIZE: Size<u32> = Size::new(1920, 1080);

/// A pod, in memory that is aligned as PipeWire reads pods.
pub struct Pod {
    words: Vec<u64>,
}

impl Pod {
    pub fn as_ptr(&self) -> *const c_void {
        self.words.as_ptr().cast()
    }

    pub fn bytes(&self) -> Vec<u8> {
        self.words.iter().flat_map(|word| word.to_ne_bytes()).collect()
    }
}

#[derive(Default)]
struct Builder {
    bytes: Vec<u8>,
}

impl Builder {
    fn u32(&mut self, value: u32) {
        self.bytes.extend_from_slice(&value.to_ne_bytes());
    }

    fn pad(&mut self) {
        let padded_length = self.bytes.len().next_multiple_of(8);
        self.bytes.resize(padded_length, 0);
    }

    fn header(&mut self, size: u32, pod_type: u32) {
        self.u32(size);
        self.u32(pod_type);
    }

    fn id(&mut self, value: u32) {
        self.header(4, TYPE_ID);
        self.u32(value);
        self.pad();
    }

    fn int(&mut self, value: u32) {
        self.header(4, TYPE_INT);
        self.u32(value);
        self.pad();
    }

    fn pair(&mut self, pod_type: u32, (first, second): (u32, u32)) {
        self.header(8, pod_type);
        self.u32(first);
        self.u32(second);
    }

    /// A choice of values of a type whose bodies are the given number of 32-bit numbers each.
    fn choice(&mut self, choice_type: u32, child_type: u32, values: &[&[u32]]) {
        let child_size = values.first().map_or(0, |value| value.len().wrapping_mul(4));
        let size = values.len().wrapping_mul(child_size).wrapping_add(16);
        self.header(u32::try_from(size).unwrap_or(u32::MAX), TYPE_CHOICE);
        self.u32(choice_type);
        self.u32(0);
        self.header(u32::try_from(child_size).unwrap_or(u32::MAX), child_type);
        for value in values {
            for &number in *value {
                self.u32(number);
            }
        }
        self.pad();
    }

    fn property(&mut self, key: u32, value: impl FnOnce(&mut Self)) {
        self.u32(key);
        self.u32(0);
        value(self);
    }

    fn object(object_type: u32, id: u32, properties: impl FnOnce(&mut Self)) -> Pod {
        let mut builder = Self::default();
        builder.header(0, TYPE_OBJECT);
        builder.u32(object_type);
        builder.u32(id);
        properties(&mut builder);
        let size = u32::try_from(builder.bytes.len().wrapping_sub(8)).unwrap_or(u32::MAX);
        builder.bytes[..4].copy_from_slice(&size.to_ne_bytes());
        Pod {
            words: builder
                .bytes
                .as_chunks::<8>()
                .0
                .iter()
                .map(|word| u64::from_ne_bytes(*word))
                .collect(),
        }
    }
}

/// The formats of video that a stream takes, of any size, at a rate that the desktop keeps to at most the given number
/// of frames a second. The desktop delivers the last frame of a burst of changes nonetheless, once the rate allows.
pub fn offered_formats(max_frames_per_second: u32) -> Pod {
    Builder::object(TYPE_OBJECT_FORMAT, PARAM_ENUM_FORMAT, |builder| {
        builder.property(FORMAT_MEDIA_TYPE, |builder| builder.id(MEDIA_TYPE_VIDEO));
        builder.property(FORMAT_MEDIA_SUBTYPE, |builder| builder.id(MEDIA_SUBTYPE_RAW));
        // Pixels of four bytes, whose fourth byte the stream does not read. The first, which is given again after it,
        // is the one that the stream prefers.
        builder.property(FORMAT_VIDEO_FORMAT, |builder| {
            builder.choice(
                CHOICE_ENUM,
                TYPE_ID,
                &[
                    &[VIDEO_FORMAT_BGRX],
                    &[VIDEO_FORMAT_BGRX],
                    &[VIDEO_FORMAT_BGRA],
                    &[VIDEO_FORMAT_RGBX],
                    &[VIDEO_FORMAT_RGBA],
                ],
            );
        });
        builder.property(FORMAT_VIDEO_SIZE, |builder| {
            builder.choice(
                CHOICE_RANGE,
                TYPE_RECTANGLE,
                &[
                    &[SUGGESTED_SOURCE_SIZE.width(), SUGGESTED_SOURCE_SIZE.height()],
                    &[1, 1],
                    &[MAX_VIDEO_FRAME_DIMENSION, MAX_VIDEO_FRAME_DIMENSION],
                ],
            );
        });
        // A rate of nothing says that frames come as the source changes, rather than at a rate.
        builder.property(FORMAT_VIDEO_FRAMERATE, |builder| builder.pair(TYPE_FRACTION, (0, 1)));
        builder.property(FORMAT_VIDEO_MAX_FRAMERATE, |builder| {
            builder.choice(
                CHOICE_RANGE,
                TYPE_FRACTION,
                &[&[max_frames_per_second, 1], &[0, 1], &[max_frames_per_second, 1]],
            );
        });
    })
}

/// Buffers of memory that the stream can map, which rules out those of the GPU, with every row of the frame in one
/// block of it.
pub fn buffers() -> Pod {
    Builder::object(TYPE_OBJECT_PARAM_BUFFERS, PARAM_BUFFERS, |builder| {
        builder.property(PARAM_BUFFERS_BLOCKS, |builder| builder.int(1));
        builder.property(PARAM_BUFFERS_DATA_TYPE, |builder| {
            builder.choice(CHOICE_FLAGS, TYPE_INT, &[&[(1 << DATA_MEM_PTR) | (1 << DATA_MEM_FD)]]);
        });
    })
}

/// A buffer's metadata of the type and size, which the desktop fills in where it can.
pub fn metadata(meta_type: u32, size: u32) -> Pod {
    Builder::object(TYPE_OBJECT_PARAM_META, PARAM_META, |builder| {
        builder.property(PARAM_META_TYPE, |builder| builder.id(meta_type));
        builder.property(PARAM_META_SIZE, |builder| builder.int(size));
    })
}

/// The format of the video format and size that a desktop settles on, as `spa_format_video_raw_build()` writes it, for
/// tests to give a stream.
#[cfg(test)]
pub fn settled_format(video_format: u32, size: Size<u32>, max_frames_per_second: u32) -> Pod {
    Builder::object(TYPE_OBJECT_FORMAT, PARAM_FORMAT, |builder| {
        builder.property(FORMAT_MEDIA_TYPE, |builder| builder.id(MEDIA_TYPE_VIDEO));
        builder.property(FORMAT_MEDIA_SUBTYPE, |builder| builder.id(MEDIA_SUBTYPE_RAW));
        builder.property(FORMAT_VIDEO_FORMAT, |builder| builder.id(video_format));
        builder.property(FORMAT_VIDEO_SIZE, |builder| {
            builder.pair(TYPE_RECTANGLE, (size.width(), size.height()));
        });
        builder.property(FORMAT_VIDEO_FRAMERATE, |builder| builder.pair(TYPE_FRACTION, (0, 1)));
        builder.property(FORMAT_VIDEO_MAX_FRAMERATE, |builder| {
            builder.pair(TYPE_FRACTION, (max_frames_per_second, 1));
        });
    })
}

/// What the stream makes its frames of: pixels of four bytes in the order, of a frame of the size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VideoFormat {
    pub channel_order: ChannelOrder,
    pub size: Size<u32>,
}

struct Reader<'a> {
    bytes: &'a [u8],
}

impl<'a> Reader<'a> {
    fn u32_at(&self, offset: usize) -> Option<u32> {
        let bytes = self.bytes.get(offset..offset.checked_add(4)?)?;
        Some(u32::from_ne_bytes(bytes.try_into().ok()?))
    }

    /// The type and the body of the pod at the offset, and the offset of what follows it.
    fn pod_at(&self, offset: usize) -> Option<(u32, Reader<'a>, usize)> {
        let size = usize::try_from(self.u32_at(offset)?).ok()?;
        let pod_type = self.u32_at(offset.checked_add(4)?)?;
        let body_start = offset.checked_add(8)?;
        let body = self.bytes.get(body_start..body_start.checked_add(size)?)?;
        let next = body_start.checked_add(size)?.next_multiple_of(8);
        Some((pod_type, Reader { bytes: body }, next))
    }
}

/// The value of a property, which is the value itself, or a choice without alternatives that a format was fixated to,
/// whose first value is the one taken.
fn fixed_value(value_type: u32, value: Reader<'_>) -> Option<(u32, Reader<'_>)> {
    if value_type != TYPE_CHOICE {
        return Some((value_type, value));
    }
    if value.u32_at(0)? != CHOICE_NONE {
        return None;
    }
    let child_size = usize::try_from(value.u32_at(8)?).ok()?;
    let child_type = value.u32_at(12)?;
    let first = value.bytes.get(16..16usize.checked_add(child_size)?)?;
    Some((child_type, Reader { bytes: first }))
}

/// The format that the desktop settled on, if it is one that the stream offered and of a size that a frame can have.
pub fn parse_video_format(pod: &[u8]) -> Option<VideoFormat> {
    let (pod_type, object, _) = Reader { bytes: pod }.pod_at(0)?;
    if pod_type != TYPE_OBJECT || object.u32_at(0)? != TYPE_OBJECT_FORMAT {
        return None;
    }

    let (mut media_type, mut media_subtype, mut video_format, mut size) = (None, None, None, None);
    let mut offset = 8;
    while offset < object.bytes.len() {
        let key = object.u32_at(offset)?;
        let (value_type, value, next) = object.pod_at(offset.checked_add(8)?)?;
        offset = next;
        // Frames in the memory of the GPU, which the stream did not offer to take.
        if key == FORMAT_VIDEO_MODIFIER {
            return None;
        }
        let Some((value_type, value)) = fixed_value(value_type, value) else {
            continue;
        };
        match (key, value_type) {
            (FORMAT_MEDIA_TYPE, TYPE_ID) => media_type = value.u32_at(0),
            (FORMAT_MEDIA_SUBTYPE, TYPE_ID) => media_subtype = value.u32_at(0),
            (FORMAT_VIDEO_FORMAT, TYPE_ID) => video_format = value.u32_at(0),
            (FORMAT_VIDEO_SIZE, TYPE_RECTANGLE) => size = Some(Size::new(value.u32_at(0)?, value.u32_at(4)?)),
            _ => {}
        }
    }

    if media_type != Some(MEDIA_TYPE_VIDEO) || media_subtype != Some(MEDIA_SUBTYPE_RAW) {
        return None;
    }
    let channel_order = match video_format? {
        VIDEO_FORMAT_BGRX | VIDEO_FORMAT_BGRA => ChannelOrder::Bgr,
        VIDEO_FORMAT_RGBX | VIDEO_FORMAT_RGBA => ChannelOrder::Rgb,
        _ => return None,
    };
    let size = size?;
    let is_possible_size = (1..=MAX_VIDEO_FRAME_DIMENSION).contains(&size.width())
        && (1..=MAX_VIDEO_FRAME_DIMENSION).contains(&size.height());
    is_possible_size.then_some(VideoFormat { channel_order, size })
}

#[cfg(test)]
mod tests {
    use super::*;

    // What PipeWire 1.6.8's macros build of each, as a C program printed it.
    const OFFERED_FORMATS_AT_30: [u8; 256] = [
        0xf8, 0x00, 0x00, 0x00, 0x0f, 0x00, 0x00, 0x00, 0x03, 0x00, 0x04, 0x00, 0x03, 0x00, 0x00, 0x00, 0x01, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x03, 0x00,
        0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x24, 0x00, 0x00, 0x00, 0x13, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00,
        0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00, 0x0c, 0x00, 0x00, 0x00,
        0x07, 0x00, 0x00, 0x00, 0x0b, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x00, 0x02, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x28, 0x00, 0x00, 0x00, 0x13, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x08, 0x00, 0x00, 0x00, 0x0a, 0x00, 0x00, 0x00, 0x80, 0x07, 0x00, 0x00, 0x38, 0x04, 0x00, 0x00, 0x01, 0x00,
        0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0xff, 0x7f, 0x00, 0x00, 0xff, 0x7f, 0x00, 0x00, 0x04, 0x00, 0x02, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00, 0x0b, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00,
        0x00, 0x00, 0x05, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x28, 0x00, 0x00, 0x00, 0x13, 0x00, 0x00, 0x00,
        0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00, 0x0b, 0x00, 0x00, 0x00, 0x1e, 0x00,
        0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x1e, 0x00, 0x00, 0x00,
        0x01, 0x00, 0x00, 0x00,
    ];

    const OFFERED_FORMATS_AT_60: [u8; 256] = [
        0xf8, 0x00, 0x00, 0x00, 0x0f, 0x00, 0x00, 0x00, 0x03, 0x00, 0x04, 0x00, 0x03, 0x00, 0x00, 0x00, 0x01, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x03, 0x00,
        0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x24, 0x00, 0x00, 0x00, 0x13, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00,
        0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00, 0x0c, 0x00, 0x00, 0x00,
        0x07, 0x00, 0x00, 0x00, 0x0b, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x00, 0x02, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x28, 0x00, 0x00, 0x00, 0x13, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x08, 0x00, 0x00, 0x00, 0x0a, 0x00, 0x00, 0x00, 0x80, 0x07, 0x00, 0x00, 0x38, 0x04, 0x00, 0x00, 0x01, 0x00,
        0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0xff, 0x7f, 0x00, 0x00, 0xff, 0x7f, 0x00, 0x00, 0x04, 0x00, 0x02, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00, 0x0b, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00,
        0x00, 0x00, 0x05, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x28, 0x00, 0x00, 0x00, 0x13, 0x00, 0x00, 0x00,
        0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00, 0x0b, 0x00, 0x00, 0x00, 0x3c, 0x00,
        0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x3c, 0x00, 0x00, 0x00,
        0x01, 0x00, 0x00, 0x00,
    ];

    const BUFFERS: [u8; 80] = [
        0x48, 0x00, 0x00, 0x00, 0x0f, 0x00, 0x00, 0x00, 0x04, 0x00, 0x04, 0x00, 0x05, 0x00, 0x00, 0x00, 0x02, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x14, 0x00, 0x00, 0x00, 0x13, 0x00,
        0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00,
        0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    ];

    const META_HEADER_POD: [u8; 64] = [
        0x38, 0x00, 0x00, 0x00, 0x0f, 0x00, 0x00, 0x00, 0x05, 0x00, 0x04, 0x00, 0x06, 0x00, 0x00, 0x00, 0x01, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x04, 0x00,
        0x00, 0x00, 0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    ];

    const META_VIDEO_CROP_POD: [u8; 64] = [
        0x38, 0x00, 0x00, 0x00, 0x0f, 0x00, 0x00, 0x00, 0x05, 0x00, 0x04, 0x00, 0x06, 0x00, 0x00, 0x00, 0x01, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x04, 0x00,
        0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    ];

    // spa_format_video_raw_build() of RGBx at 2560x1440, with a rate of 0/1 and at most 30/1.
    const BUILT_FORMAT: [u8; 160] = [
        0x98, 0x00, 0x00, 0x00, 0x0f, 0x00, 0x00, 0x00, 0x03, 0x00, 0x04, 0x00, 0x04, 0x00, 0x00, 0x00, 0x01, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x03, 0x00,
        0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x04, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x00,
        0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00, 0x0a, 0x00, 0x00, 0x00, 0x00, 0x0a, 0x00, 0x00,
        0xa0, 0x05, 0x00, 0x00, 0x04, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00, 0x0b, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x05, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x08, 0x00, 0x00, 0x00, 0x0b, 0x00, 0x00, 0x00, 0x1e, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
    ];

    // A format that offered BGRA and RGBA at 1280x720 within 1x1 to 4096x4096, after spa_pod_fixate().
    const FIXATED_FORMAT: [u8; 192] = [
        0xb8, 0x00, 0x00, 0x00, 0x0f, 0x00, 0x00, 0x00, 0x03, 0x00, 0x04, 0x00, 0x04, 0x00, 0x00, 0x00, 0x01, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x03, 0x00,
        0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x1c, 0x00, 0x00, 0x00, 0x13, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00,
        0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x0c, 0x00, 0x00, 0x00, 0x0c, 0x00, 0x00, 0x00, 0x0b, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x03, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x28, 0x00, 0x00, 0x00, 0x13, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00, 0x0a, 0x00, 0x00, 0x00,
        0x00, 0x05, 0x00, 0x00, 0xd0, 0x02, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x10,
        0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x04, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00,
        0x0b, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
    ];

    #[test]
    fn offered_formats_are_built_as_pipewire_builds_them() {
        assert_eq!(offered_formats(30).bytes(), OFFERED_FORMATS_AT_30);
        assert_eq!(offered_formats(60).bytes(), OFFERED_FORMATS_AT_60);
    }

    #[test]
    fn buffers_and_metadata_are_built_as_pipewire_builds_them() {
        assert_eq!(buffers().bytes(), BUFFERS);
        assert_eq!(metadata(META_HEADER, META_HEADER_SIZE).bytes(), META_HEADER_POD);
        assert_eq!(metadata(META_VIDEO_CROP, META_REGION_SIZE).bytes(), META_VIDEO_CROP_POD);
    }

    #[test]
    fn a_pod_is_aligned_as_pipewire_reads_it() {
        assert_eq!(offered_formats(30).as_ptr().align_offset(8), 0);
    }

    #[test]
    fn a_settled_format_is_built_as_spa_format_video_raw_build_builds_it() {
        assert_eq!(
            settled_format(VIDEO_FORMAT_RGBX, Size::new(2560, 1440), 30).bytes(),
            BUILT_FORMAT
        );
    }

    #[test]
    fn a_format_is_read_as_spa_format_video_raw_parse_reads_it() {
        assert_eq!(
            parse_video_format(&BUILT_FORMAT),
            Some(VideoFormat {
                channel_order: ChannelOrder::Rgb,
                size: Size::new(2560, 1440),
            })
        );
        assert_eq!(
            parse_video_format(&FIXATED_FORMAT),
            Some(VideoFormat {
                channel_order: ChannelOrder::Bgr,
                size: Size::new(1280, 720),
            })
        );
    }

    #[test]
    fn what_the_stream_did_not_offer_is_no_format_for_it() {
        // Choices that were not fixated.
        assert_eq!(parse_video_format(&OFFERED_FORMATS_AT_30), None);
        // Another kind of object.
        assert_eq!(parse_video_format(&BUFFERS), None);
        // I420, which is format 2.
        let mut i420 = BUILT_FORMAT;
        i420[80] = 2;
        assert_eq!(parse_video_format(&i420), None);
        // No size, or none that a frame can have.
        let mut empty = BUILT_FORMAT;
        empty[104..112].fill(0);
        assert_eq!(parse_video_format(&empty), None);
        let mut too_wide = BUILT_FORMAT;
        too_wide[104..108].copy_from_slice(&(MAX_VIDEO_FRAME_DIMENSION + 1).to_ne_bytes());
        assert_eq!(parse_video_format(&too_wide), None);
    }

    #[test]
    fn a_truncated_or_overlong_pod_is_no_format() {
        for length in 0..BUILT_FORMAT.len() {
            assert_eq!(parse_video_format(&BUILT_FORMAT[..length]), None, "{length} bytes");
        }
        let mut overlong = BUILT_FORMAT;
        overlong[0] = 0xff;
        assert_eq!(parse_video_format(&overlong), None);
    }
}
