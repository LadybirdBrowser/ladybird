/*
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2025, Psychpsyo <psychpsyo@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/Ptr.h>
#include <LibWeb/Bindings/MediaCapabilities.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Forward.h>

namespace Web::MediaCapabilitiesAPI {

// https://w3c.github.io/media-capabilities/#media-capabilities-interface
// MediaCapabilities is implemented in Bindings/Rust/src/media_capabilities_api/media_capabilities.rs.
class MediaCapabilities final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(MediaCapabilities, media_capabilities)

public:
    static GC::Ref<MediaCapabilities> create();
};

}
