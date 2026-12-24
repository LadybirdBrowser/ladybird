/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Math.h>
#include <LibCompositing/DisplayList/DisplayListResources.h>
#include <LibGfx/Font/Font.h>
#include <LibGfx/Font/Typeface.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>

namespace IPC {

template<>
ErrorOr<void> encode(Encoder& encoder, Compositing::DisplayListFontDescription const& description)
{
    TRY(encoder.encode(description.id));
    TRY(encoder.encode(description.typeface_id));
    TRY(encoder.encode(description.point_size));
    TRY(encoder.encode(description.variation_settings));
    TRY(encoder.encode(description.synthesis.bold));
    TRY(encoder.encode(description.synthesis.oblique_angle));
    TRY(encoder.encode(description.metrics_overrides.ascent));
    TRY(encoder.encode(description.metrics_overrides.descent));
    TRY(encoder.encode(description.metrics_overrides.line_gap));
    TRY(encoder.encode(description.palette.index));
    TRY(encoder.encode(description.palette.overrides.size()));
    for (auto const& override : description.palette.overrides) {
        TRY(encoder.encode(override.index));
        TRY(encoder.encode(override.color));
    }
    TRY(encoder.encode(description.is_invisible));
    return {};
}

template<>
ErrorOr<Compositing::DisplayListFontDescription> decode(Decoder& decoder)
{
    auto id = TRY(decoder.decode<Compositing::FontResourceId>());
    auto typeface_id = TRY(decoder.decode<u64>());
    auto point_size = TRY(decoder.decode<float>());
    auto variation_settings = TRY(decoder.decode<Gfx::FontVariationSettings>());
    Gfx::FontSynthesis synthesis;
    synthesis.bold = TRY(decoder.decode<bool>());
    synthesis.oblique_angle = TRY(decoder.decode<float>());
    if (!__builtin_isfinite(synthesis.oblique_angle) || AK::fabs(synthesis.oblique_angle) > 90)
        return Error::from_string_literal("Invalid synthetic oblique angle");
    Gfx::FontMetricsOverrides metrics_overrides;
    for (auto* override : { &metrics_overrides.ascent, &metrics_overrides.descent, &metrics_overrides.line_gap }) {
        *override = TRY(decoder.decode<Optional<float>>());
        if (override->has_value() && (!__builtin_isfinite(**override) || **override < 0))
            return Error::from_string_literal("Invalid font metrics override");
    }
    Gfx::FontPalette palette;
    palette.index = TRY(decoder.decode<u16>());
    auto override_count = TRY(decoder.decode<size_t>());
    // NB: A palette has at most 65535 entries.
    if (override_count > NumericLimits<u16>::max())
        return Error::from_string_literal("Invalid font palette override count");
    TRY(palette.overrides.try_ensure_capacity(override_count));
    for (size_t i = 0; i < override_count; ++i) {
        auto index = TRY(decoder.decode<u16>());
        auto color = TRY(decoder.decode<Gfx::Color>());
        palette.overrides.unchecked_append({ index, color });
    }
    auto is_invisible = TRY(decoder.decode<bool>());

    return Compositing::DisplayListFontDescription {
        .id = id,
        .typeface_id = typeface_id,
        .point_size = point_size,
        .variation_settings = move(variation_settings),
        .synthesis = synthesis,
        .metrics_overrides = metrics_overrides,
        .palette = move(palette),
        .is_invisible = is_invisible,
    };
}

template<>
ErrorOr<void> encode(Encoder& encoder, Compositing::TypefaceRegistration const& registration)
{
    TRY(encoder.encode(registration.typeface_id));
    TRY(encoder.encode(*registration.typeface));
    return {};
}

template<>
ErrorOr<Compositing::TypefaceRegistration> decode(Decoder& decoder)
{
    auto typeface_id = TRY(decoder.decode<u64>());
    auto typeface = TRY(decoder.decode<NonnullRefPtr<Gfx::Typeface const>>());

    return Compositing::TypefaceRegistration {
        .typeface_id = typeface_id,
        .typeface = move(typeface),
    };
}

template<>
ErrorOr<void> encode(Encoder& encoder, Compositing::DisplayListImageFrameResource const& resource)
{
    TRY(encoder.encode(resource.id));
    TRY(encoder.encode(resource.frame));
    return {};
}

template<>
ErrorOr<Compositing::DisplayListImageFrameResource> decode(Decoder& decoder)
{
    auto id = TRY(decoder.decode<Compositing::ImageFrameResourceId>());
    auto frame = TRY(decoder.decode<Gfx::DecodedImageFrame>());

    return Compositing::DisplayListImageFrameResource {
        .id = id,
        .frame = move(frame),
    };
}

template<>
ErrorOr<void> encode(Encoder& encoder, Compositing::ImageAnimation const& animation)
{
    TRY(encoder.encode(animation.frame_durations_in_milliseconds));
    TRY(encoder.encode(animation.loop_count));
    TRY(encoder.encode(animation.start_time));
    return {};
}

template<>
ErrorOr<Compositing::ImageAnimation> decode(Decoder& decoder)
{
    auto frame_durations_in_milliseconds = TRY(decoder.decode<Vector<u32>>());
    if (frame_durations_in_milliseconds.is_empty())
        return Error::from_string_literal("IPC: Image animation without frames");
    auto loop_count = TRY(decoder.decode<u32>());
    auto start_time = TRY(decoder.decode<Optional<MonotonicTime>>());

    return Compositing::ImageAnimation {
        .frame_durations_in_milliseconds = move(frame_durations_in_milliseconds),
        .loop_count = loop_count,
        .start_time = start_time,
    };
}

template<>
ErrorOr<void> encode(Encoder& encoder, Compositing::EncodedImageResource const& resource)
{
    TRY(encoder.encode(resource.id));
    TRY(encoder.encode(resource.natural_size));
    TRY(encoder.encode(resource.can_decode_at_reduced_sizes));
    TRY(encoder.encode(resource.encoded_data));
    TRY(encoder.encode(resource.pixels));
    TRY(encoder.encode(resource.animation));
    return {};
}

template<>
ErrorOr<Compositing::EncodedImageResource> decode(Decoder& decoder)
{
    auto id = TRY(decoder.decode<Compositing::ImageFrameResourceId>());
    auto natural_size = TRY(decoder.decode<Gfx::IntSize>());
    if (natural_size.is_empty())
        return Error::from_string_literal("IPC: Invalid natural size of an encoded image");
    auto can_decode_at_reduced_sizes = TRY(decoder.decode<bool>());
    auto encoded_data = TRY(decoder.decode<Core::AnonymousBuffer>());
    if (!encoded_data.is_valid())
        return Error::from_string_literal("IPC: Encoded image without its data");
    auto pixels = TRY(decoder.decode<Optional<Gfx::DecodedImageFrame>>());
    auto animation = TRY(decoder.decode<Optional<Compositing::ImageAnimation>>());
    if (animation.has_value() && (!pixels.has_value() || pixels->size() != natural_size))
        return Error::from_string_literal("IPC: Animated image without its first frame");

    return Compositing::EncodedImageResource {
        .id = id,
        .natural_size = natural_size,
        .can_decode_at_reduced_sizes = can_decode_at_reduced_sizes,
        .encoded_data = move(encoded_data),
        .pixels = move(pixels),
        .animation = move(animation),
    };
}

}
