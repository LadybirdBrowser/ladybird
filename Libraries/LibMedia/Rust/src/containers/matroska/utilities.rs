/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codec_id::CodecID;
use crate::container_id::ContainerID;

pub const fn supports_codec_in_container(container_id: ContainerID, codec_id: CodecID) -> bool {
    if matches!(container_id, ContainerID::WebM) {
        return matches!(
            codec_id,
            CodecID::VP8 | CodecID::VP9 | CodecID::AV1 | CodecID::Vorbis | CodecID::Opus
        );
    }

    if !matches!(container_id, ContainerID::Matroska) {
        return false;
    }

    matches!(
        codec_id,
        CodecID::VP8
            | CodecID::VP9
            | CodecID::H264
            | CodecID::H265
            | CodecID::MP3
            | CodecID::AAC
            | CodecID::AV1
            | CodecID::Theora
            | CodecID::Vorbis
            | CodecID::Opus
            | CodecID::FLAC
            | CodecID::U8
            | CodecID::S16LE
            | CodecID::S24LE
            | CodecID::S32LE
            | CodecID::F32LE
    )
}
