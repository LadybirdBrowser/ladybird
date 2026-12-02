/*
 * Copyright (c) 2024, Gregory Bertilson <zaggy1024@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Format.h>
#include <LibGfx/Size.h>

namespace Media {

struct Subsampling {
public:
    static constexpr Subsampling yuv420() { return { true, true }; }
    static constexpr Subsampling yuv422() { return { true, false }; }
    static constexpr Subsampling yuv444() { return { false, false }; }

    constexpr Subsampling(bool x, bool y)
        : m_x(x)
        , m_y(y)
    {
    }

    Subsampling() = default;

    bool operator==(Subsampling const&) const = default;

    bool x() const { return m_x; }
    bool y() const { return m_y; }

    static u32 subsampled_size(bool subsampled, u32 size)
    {
        u32 subsampled_as_int = static_cast<u32>(subsampled);
        return (size + subsampled_as_int) >> subsampled_as_int;
    }

    template<Integral T>
    Gfx::Size<T> subsampled_size(Gfx::Size<T> size) const
    {
        return {
            subsampled_size(x(), size.width()),
            subsampled_size(y(), size.height())
        };
    }

private:
    bool m_x = false;
    bool m_y = false;
};

}

namespace AK {

template<>
struct Formatter<Media::Subsampling> : Formatter<StringView> {
    ErrorOr<void> format(FormatBuilder& builder, Media::Subsampling subsampling)
    {
        if (subsampling.x())
            return Formatter<StringView>::format(builder, subsampling.y() ? "4:2:0"sv : "4:2:2"sv);
        return Formatter<StringView>::format(builder, subsampling.y() ? "4:4:0"sv : "4:4:4"sv);
    }
};

}
