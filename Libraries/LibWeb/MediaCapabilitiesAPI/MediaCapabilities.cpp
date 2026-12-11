/*
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2025, Psychpsyo <psychpsyo@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/MediaCapabilitiesAPI/MediaCapabilities.h>

namespace Web::MediaCapabilitiesAPI {

extern "C" {
// Defined in Bindings/Rust/src/media_capabilities_api/media_capabilities.rs.
void* web_rust_media_capabilities_create();
}

GC::Ref<MediaCapabilities> MediaCapabilities::create()
{
    return *static_cast<MediaCapabilities*>(web_rust_media_capabilities_create());
}

}
