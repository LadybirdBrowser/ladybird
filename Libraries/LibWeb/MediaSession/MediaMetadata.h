/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16String.h>
#include <AK/Vector.h>
#include <LibWeb/Bindings/MediaMetadata.h>
#include <LibWeb/Bindings/RustInterface.h>

namespace Web::MediaSession {

struct ArtworkImage {
    Utf16String src;
    Utf16String sizes;
};

// https://w3c.github.io/mediasession/#mediametadata
// MediaMetadata is implemented in Bindings/Rust/src/media_session/media_metadata.rs.
class MediaMetadata final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(MediaMetadata, media_metadata)

public:
    Utf16String title() const;
    Utf16String artist() const;
    Utf16String album() const;
    // How many times the artwork has been set.
    u64 artwork_version() const;
    Vector<ArtworkImage> artwork_images() const;
};

}
