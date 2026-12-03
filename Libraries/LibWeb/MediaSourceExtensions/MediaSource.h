/*
 * Copyright (c) 2024, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/Ptr.h>
#include <LibWeb/Bindings/MediaSource.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/MimeSniff/MimeType.h>

namespace Web::MediaSourceExtensions {

// https://w3c.github.io/media-source/#dom-mediasource
// MediaSource and ManagedMediaSource are implemented in Bindings/Rust/src/media_source_extensions/, and C++ names an
// object of either by this class.
class MediaSource final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(MediaSource, media_source)

public:
    bool ready_state_is_closed() const;
    void set_has_ever_been_attached();
    void set_assigned_to_media_element(HTML::HTMLMediaElement&);
    void set_ready_state_to_open_and_fire_sourceopen_event();

    // https://w3c.github.io/media-source/#mediasource-detach
    void detach_from_media_element();

    // Whether a byte stream format handles the type and every codec it lists; whether decoders exist is asked separately.
    static bool mime_type_is_supported_in_a_byte_stream(MimeSniff::MimeType const&);
};

}
