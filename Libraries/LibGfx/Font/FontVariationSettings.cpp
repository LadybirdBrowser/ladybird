/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/QuickSort.h>
#include <LibGfx/Font/FontVariationSettings.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>

namespace Gfx {

void FontVariationSettings::set_all(ReadonlySpan<FontVariationAxis> axes_to_set)
{
    if (axes_to_set.is_empty())
        return;

    struct OrderedAxis {
        FontVariationAxis axis;
        size_t order;
    };
    Vector<OrderedAxis> ordered_axes;
    ordered_axes.ensure_capacity(axes.size() + axes_to_set.size());
    for (auto const& axis : axes)
        ordered_axes.unchecked_append({ axis, ordered_axes.size() });
    for (auto const& axis : axes_to_set)
        ordered_axes.unchecked_append({ axis, ordered_axes.size() });
    quick_sort(ordered_axes, [](auto const& a, auto const& b) {
        return a.axis.tag == b.axis.tag ? a.order < b.order : a.axis.tag < b.axis.tag;
    });

    axes.clear_with_capacity();
    for (auto const& [axis, order] : ordered_axes) {
        if (!axes.is_empty() && axes.last().tag == axis.tag)
            axes.last() = axis;
        else
            axes.append(axis);
    }
}

}

namespace IPC {

template<>
ErrorOr<void> encode(Encoder& encoder, Gfx::FontVariationSettings const& settings)
{
    TRY(encoder.encode_size(settings.axes.size()));
    for (auto const& axis : settings.axes) {
        TRY(encoder.encode(axis.tag.to_u32()));
        TRY(encoder.encode(axis.value));
    }
    return {};
}

template<>
ErrorOr<Gfx::FontVariationSettings> decode(Decoder& decoder)
{
    auto axis_count = TRY(decoder.decode_size());
    Gfx::FontVariationSettings settings;
    TRY(settings.axes.try_ensure_capacity(axis_count));
    for (size_t i = 0; i < axis_count; ++i) {
        auto tag = Gfx::FourCC::from_u32(TRY(decoder.decode<u32>()));
        auto value = TRY(decoder.decode<float>());
        if (!settings.axes.is_empty() && !(settings.axes.last().tag < tag))
            return Error::from_string_literal("Font variation axes are not sorted");
        settings.axes.unchecked_append({ tag, value });
    }
    return settings;
}

}
