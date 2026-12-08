/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codec_id::CodecID;
use crate::container_id::ContainerID;
use crate::containers::isobmff::reader::Reader;
use crate::containers::matroska::utilities::supports_codec_in_container;

// https://w3c.github.io/mse-byte-stream-format-isobmff/
pub fn isobmff_byte_stream_supports_codec(codec_string: &str, codec_id: CodecID) -> bool {
    if !Reader::supports_codec(codec_id) {
        return false;
    }
    if codec_id == CodecID::VP8 {
        return false;
    }
    if codec_id == CodecID::VP9 {
        return codec_string.starts_with("vp09");
    }
    if codec_id == CodecID::MP3 {
        return codec_string.starts_with("mp4a.");
    }
    true
}

// https://w3c.github.io/mse-byte-stream-format-webm/
pub fn webm_byte_stream_supports_codec(_codec_string: &str, codec_id: CodecID) -> bool {
    supports_codec_in_container(ContainerID::WebM, codec_id)
}
