/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/Types.h>
#include <AK/Utf16String.h>
#include <LibWeb/Export.h>
#include <LibWeb/MediaClient/Forward.h>

namespace MediaClient {

// A track of a playback, which the client in Rust describes.
class WEB_API Track {
public:
    // Takes the track over.
    static Track adopt(RustFFI::Track*);
    static Track copy_of(RustFFI::Track const&);

    Track(Track const&);
    Track(Track&&);
    Track& operator=(Track const&);
    Track& operator=(Track&&);
    ~Track();

    bool operator==(Track const&) const;

    u64 identifier() const;
    TrackType type() const;
    // A libmedia_rust::track::Kind.
    u8 kind() const;
    Utf16String label() const;
    Utf16String language() const;

    struct VideoData {
        u64 pixel_width { 0 };
        u64 pixel_height { 0 };
    };
    VideoData video_data() const;

    RustFFI::Track const& rust_track() const { return *m_track; }
    // Hands the track over to Rust.
    RustFFI::Track* leak_rust_track() &&;

private:
    explicit Track(RustFFI::Track*);

    RustFFI::Track* m_track { nullptr };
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
