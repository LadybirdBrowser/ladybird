/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16String.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWebCommon/Bindings/MediaDeviceInfo.h>

namespace Web::MediaCapture {

using MediaDeviceKind = Bindings::MediaDeviceKind;

// https://w3c.github.io/mediacapture-main/#device-info
// MediaDeviceInfo is implemented in Bindings/Rust/src/media_capture/media_device_info.rs.
class MediaDeviceInfo final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(MediaDeviceInfo, media_device_info)

public:
    [[nodiscard]] static GC::Ref<MediaDeviceInfo> create(Utf16String device_id, MediaDeviceKind kind, Utf16String label, Utf16String group_id);

    // Whether the other object has the same kind, device ID, label and group ID.
    bool matches(MediaDeviceInfo const&) const;
};

}
