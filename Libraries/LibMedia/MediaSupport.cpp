/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibMedia/MediaSupport.h>

namespace Media {

// A container whose MIME type names its only codec needs no codecs parameter to be identified.
Optional<ParsedCodec> codec_implied_by_file_container(ContainerMimeType mime_type)
{
    switch (mime_type.container_id) {
    case ContainerID::AAC:
        // The audio/aac registration covers AAC up to the HE-AAC v2 profile.
        return ParsedCodec { Codecs::AAC::Parameters { Codecs::AAC::MPEG4_AUDIO_OBJECT_TYPE_INDICATION, Codecs::AAC::PARAMETRIC_STEREO_AUDIO_OBJECT_TYPE } };
    case ContainerID::FLAC:
        return ParsedCodec { CodecID::FLAC };
    case ContainerID::MPEGAudio:
    case ContainerID::ISOBMFF:
    case ContainerID::Matroska:
    case ContainerID::Ogg:
    case ContainerID::WAV:
    case ContainerID::WebM:
        return {};
    }
    VERIFY_NOT_REACHED();
}

}
