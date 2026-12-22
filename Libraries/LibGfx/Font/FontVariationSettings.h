/*
 * Copyright (c) 2025, Norbiros <me@norbiros.dev>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/Vector.h>
#include <LibGfx/FourCC.h>
#include <LibIPC/Forward.h>

namespace Gfx {

struct FontVariationAxis {
    FourCC tag;
    float value;

    bool operator==(FontVariationAxis const&) const = default;
};

// FIXME: Support other named axes like 'slnt', 'ital', 'opsz', 'GRAD', etc.
struct FontVariationSettings {
    // Sorted by tag.
    Vector<FontVariationAxis, 4> axes;

    void set(FourCC tag, float value)
    {
        auto index = axes.find_first_index_if([&](auto const& axis) { return !(axis.tag < tag); }).value_or(axes.size());
        if (index < axes.size() && axes[index].tag == tag)
            axes[index].value = value;
        else
            axes.insert(index, { tag, value });
    }

    // Sets the axes in their order, so the last value of an axis stays.
    void set_all(ReadonlySpan<FontVariationAxis>);

    Optional<float> get(FourCC tag) const
    {
        auto axis = axes.find_if([&](auto const& axis) { return axis.tag == tag; });
        return axis == axes.end() ? Optional<float> {} : axis->value;
    }

    // https://learn.microsoft.com/en-us/typography/opentype/spec/dvaraxistag_wght
    void set_weight(float value)
    {
        set(FourCC("wght"), value);
    }

    // https://learn.microsoft.com/en-us/typography/opentype/spec/dvaraxistag_wdth
    void set_width(float value)
    {
        set(FourCC("wdth"), value);
    }

    // https://learn.microsoft.com/en-us/typography/opentype/spec/dvaraxistag_opsz
    void set_optical_sizing(float value)
    {
        set(FourCC("opsz"), value);
    }

    bool is_empty() const { return axes.is_empty(); }
};

}

namespace IPC {

template<>
ErrorOr<void> encode(Encoder&, Gfx::FontVariationSettings const&);

template<>
ErrorOr<Gfx::FontVariationSettings> decode(Decoder&);

}
