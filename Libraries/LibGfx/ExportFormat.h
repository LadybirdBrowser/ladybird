/*
 * Copyright (c) 2024-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Types.h>

namespace Gfx {

#define ENUMERATE_EXPORT_FORMATS(X) \
    X(Luminance8)                   \
    X(LuminanceAlpha88)             \
    X(Alpha8)                       \
    X(Red8)                         \
    X(RG88)                         \
    X(RGB565)                       \
    X(RGBA5551)                     \
    X(RGBA4444)                     \
    X(RGB888)                       \
    X(RGBA8888)                     \
    X(Luminance32F)                 \
    X(LuminanceAlpha32F)            \
    X(Alpha32F)                     \
    X(Red32F)                       \
    X(RG32F)                        \
    X(RGB32F)                       \
    X(RGBA32F)                      \
    X(Luminance16F)                 \
    X(LuminanceAlpha16F)            \
    X(Alpha16F)                     \
    X(Red16F)                       \
    X(RG16F)                        \
    X(RGB16F)                       \
    X(RGBA16F)

enum class ExportFormat : u8 {
#define ENUMERATE_EXPORT_FORMAT(format) format,
    ENUMERATE_EXPORT_FORMATS(ENUMERATE_EXPORT_FORMAT)
#undef ENUMERATE_EXPORT_FORMAT
};

struct ExportFlags {
    enum : u8 {
        PremultiplyAlpha = 1 << 0,
        FlipY = 1 << 1,
    };
};

}
