/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Utf16View.h>
#include <LibWeb/MediaClient/Track.h>

namespace MediaClient {

Track Track::adopt(RustFFI::Track* track)
{
    VERIFY(track);
    return Track { track };
}

Track Track::copy_of(RustFFI::Track const& track)
{
    return Track { RustFFI::media_client_track_clone(&track) };
}

Track::Track(RustFFI::Track* track)
    : m_track(track)
{
}

Track::Track(Track const& other)
    : m_track(RustFFI::media_client_track_clone(other.m_track))
{
}

Track::Track(Track&& other)
    : m_track(exchange(other.m_track, nullptr))
{
}

Track& Track::operator=(Track const& other)
{
    if (this != &other)
        *this = Track { other };
    return *this;
}

Track& Track::operator=(Track&& other)
{
    if (this == &other)
        return *this;
    if (m_track)
        RustFFI::media_client_track_destroy(m_track);
    m_track = exchange(other.m_track, nullptr);
    return *this;
}

Track::~Track()
{
    if (m_track)
        RustFFI::media_client_track_destroy(m_track);
}

bool Track::operator==(Track const& other) const
{
    return RustFFI::media_client_track_equals(m_track, other.m_track);
}

u64 Track::identifier() const
{
    return RustFFI::media_client_track_identifier(m_track);
}

TrackType Track::type() const
{
    return RustFFI::media_client_track_type(m_track);
}

u8 Track::kind() const
{
    return RustFFI::media_client_track_kind(m_track);
}

static Utf16String string_from_code_units(ReadonlySpan<u16> code_units)
{
    return Utf16String::from_utf16(Utf16View { reinterpret_cast<char16_t const*>(code_units.data()), code_units.size() });
}

Utf16String Track::label() const
{
    ReadonlySpan<u16> code_units;
    RustFFI::media_client_track_label(m_track, &code_units);
    return string_from_code_units(code_units);
}

Utf16String Track::language() const
{
    ReadonlySpan<u16> code_units;
    RustFFI::media_client_track_language(m_track, &code_units);
    return string_from_code_units(code_units);
}

Track::VideoData Track::video_data() const
{
    return {
        .pixel_width = RustFFI::media_client_track_video_pixel_width(m_track),
        .pixel_height = RustFFI::media_client_track_video_pixel_height(m_track),
    };
}

RustFFI::Track* Track::leak_rust_track() &&
{
    return exchange(m_track, nullptr);
}

}
