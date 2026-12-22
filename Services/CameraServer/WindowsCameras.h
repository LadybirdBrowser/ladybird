/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/Error.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/Span.h>
#include <AK/StringView.h>
#include <AK/Vector.h>
#include <CameraServer/CameraBackend.h>
#include <LibCamera/DeviceInfo.h>
#include <LibCamera/StreamRequest.h>

namespace CameraServer {

#define TRY_HR(expression)                                                       \
    ({                                                                           \
        AK_IGNORE_DIAGNOSTIC("-Wshadow", HRESULT _temporary_hr = (expression);); \
        if (FAILED(_temporary_hr)) [[unlikely]]                                  \
            return Error::from_windows_error(_temporary_hr);                     \
    })

enum class ConversionCost : u8 {
    None,
    Low,
    High,
};

struct CameraMode {
    u32 width { 0 };
    u32 height { 0 };
    u32 frame_rate { 0 };
    ConversionCost conversion_cost { ConversionCost::None };
    u32 index { 0 };
};

Optional<CameraMode> select_camera_mode(ReadonlySpan<CameraMode>, Camera::StreamRequest const&);

ByteString byte_string_from_wide_string(wchar_t const*);

void prepare_media_foundation();
ErrorOr<Vector<Camera::DeviceInfo>> media_foundation_cameras();
ErrorOr<NonnullOwnPtr<CameraStream>> open_media_foundation_camera(StringView symbolic_link, Camera::StreamRequest const&, NonnullRefPtr<CameraStreamListener>);

void prepare_direct_show();
ErrorOr<Vector<Camera::DeviceInfo>> direct_show_software_cameras();
ErrorOr<NonnullOwnPtr<CameraStream>> open_direct_show_camera(StringView moniker_name, Camera::StreamRequest const&, NonnullRefPtr<CameraStreamListener>);

}
