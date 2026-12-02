/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Format.h>
#include <AK/Optional.h>
#include <AK/StringView.h>
#include <LibMedia/Export.h>

namespace Media {

enum class ContainerID : u8 {
    ISOBMFF,
    Matroska,
    WebM,
    Ogg,
    MPEGAudio,
    AAC,
    FLAC,
    WAV,
};

enum class ContainerMediaType : u8 {
    Audio,
    Video,
    Application,
};

struct ContainerMimeType {
    ContainerID container_id;
    ContainerMediaType media_type;

    bool operator==(ContainerMimeType const&) const = default;
};

MEDIA_API Optional<ContainerMimeType> container_mime_type_from_mime_type(StringView type, StringView subtype);

constexpr StringView container_id_to_string(ContainerID container_id)
{
    switch (container_id) {
    case ContainerID::ISOBMFF:
        return "ISOBMFF"sv;
    case ContainerID::Matroska:
        return "Matroska"sv;
    case ContainerID::WebM:
        return "WebM"sv;
    case ContainerID::Ogg:
        return "Ogg"sv;
    case ContainerID::MPEGAudio:
        return "MPEG audio"sv;
    case ContainerID::AAC:
        return "ADTS"sv;
    case ContainerID::FLAC:
        return "FLAC"sv;
    case ContainerID::WAV:
        return "WAV"sv;
    }
    VERIFY_NOT_REACHED();
}

}

namespace AK {

template<>
struct Formatter<Media::ContainerID> : Formatter<StringView> {
    ErrorOr<void> format(FormatBuilder& builder, Media::ContainerID container_id)
    {
        return Formatter<StringView>::format(builder, Media::container_id_to_string(container_id));
    }
};

}
