/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/Types.h>
#include <AK/Utf16String.h>
#include <AK/Utf16View.h>
#include <LibWeb/MediaClient/Forward.h>
#include <LibWeb/MediaClient/RustFFI.h>

namespace MediaClient {

// A track of a playback, as the client in Rust describes it.
class Track {
public:
    static Track from_ffi(RustFFI::FfiTrack const& track)
    {
        auto string_from_code_units = [](ReadonlySpan<u16> code_units) {
            return Utf16String::from_utf16(Utf16View { reinterpret_cast<char16_t const*>(code_units.data()), code_units.size() });
        };
        Track result;
        result.m_identifier = track.identifier;
        result.m_type = track.type;
        result.m_kind = track.kind;
        result.m_label = string_from_code_units(track.label);
        result.m_language = string_from_code_units(track.language);
        result.m_video_data = { .pixel_width = track.video_pixel_width, .pixel_height = track.video_pixel_height };
        return result;
    }

    bool operator==(Track const& other) const { return m_type == other.m_type && m_identifier == other.m_identifier; }

    u64 identifier() const { return m_identifier; }
    TrackType type() const { return m_type; }
    // A libmedia_rust::track::Kind.
    u8 kind() const { return to_underlying(m_kind); }
    Utf16String const& label() const { return m_label; }
    Utf16String const& language() const { return m_language; }

    struct VideoData {
        u64 pixel_width { 0 };
        u64 pixel_height { 0 };
    };
    VideoData video_data() const { return m_video_data; }

private:
    Track() = default;

    u64 m_identifier { 0 };
    TrackType m_type { TrackType::Unknown };
    RustFFI::Kind m_kind { RustFFI::Kind::None };
    Utf16String m_label;
    Utf16String m_language;
    VideoData m_video_data;
};

// A Media::DecoderError, as the client reports it.
class DecoderError {
public:
    DecoderError(DecoderErrorCategory category, ByteString description)
        : m_category(category)
        , m_description(move(description))
    {
    }

    static DecoderError from_ffi(RustFFI::FfiDecoderError const& error)
    {
        return { error.category, ByteString { StringView { error.description } } };
    }

    DecoderErrorCategory category() const { return m_category; }
    StringView description() const { return m_description; }

private:
    DecoderErrorCategory m_category;
    ByteString m_description;
};

}
