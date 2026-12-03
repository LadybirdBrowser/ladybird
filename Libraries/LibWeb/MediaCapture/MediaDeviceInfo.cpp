/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibWeb/MediaCapture/MediaDeviceInfo.h>

namespace Web::MediaCapture {

extern "C" {
// Defined in Bindings/Rust/src/media_capture/media_device_info.rs.
MediaDeviceInfo* web_rust_media_device_info_create(JSVM*, FlatPtr device_id, MediaDeviceKind, FlatPtr label, FlatPtr group_id);
bool web_rust_media_device_info_matches(MediaDeviceInfo const*, MediaDeviceInfo const*);
}

GC::Ref<MediaDeviceInfo> MediaDeviceInfo::create(Utf16String device_id, MediaDeviceKind kind, Utf16String label, Utf16String group_id)
{
    return *web_rust_media_device_info_create(JS::HostABI::vm_to_abi(JS::VM::the()), move(device_id).into_raw(), kind, move(label).into_raw(), move(group_id).into_raw());
}

bool MediaDeviceInfo::matches(MediaDeviceInfo const& other) const
{
    return web_rust_media_device_info_matches(this, &other);
}

}
