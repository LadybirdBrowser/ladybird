/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Array.h>
#include <LibGfx/Bitmap.h>
#include <LibIPC/Forward.h>

namespace Gfx {

struct GainMapMetadata {
    // The gain bounds and headrooms are base-2 logarithms.
    Array<float, 3> gain_map_min;
    Array<float, 3> gain_map_max;
    Array<float, 3> gamma;
    Array<float, 3> base_offset;
    Array<float, 3> alternate_offset;
    float base_hdr_headroom;
    float alternate_hdr_headroom;
    bool use_base_color_space;

    bool is_valid() const;
};

struct GainMap {
    NonnullRefPtr<Bitmap> image;
    GainMapMetadata metadata;
};

}

namespace IPC {

template<>
ErrorOr<void> encode(Encoder&, Gfx::GainMapMetadata const&);
template<>
ErrorOr<Gfx::GainMapMetadata> decode(Decoder&);

template<>
ErrorOr<void> encode(Encoder&, Gfx::GainMap const&);
template<>
ErrorOr<Gfx::GainMap> decode(Decoder&);

}
