/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ScopeGuard.h>
#include <Compositor/ContextRasterTargets.h>
#include <LibGfx/Font/Font.h>
#include <LibGfx/Font/FontDatabase.h>

#include <harfbuzz/hb.h>

namespace Compositor {

ContextRasterTargets::ContextRasterTargets(OwnedCanvasSurfaces canvas_surfaces)
    : m_canvas_surfaces(canvas_surfaces)
{
}

bool ContextRasterTargets::describe_display_list_fonts(ReadonlySpan<Compositing::DisplayListFontDescription> descriptions, Compositing::RegisteredTypefaces const& registered_typefaces)
{
    if (!m_fonts.add_described_fonts_made_of_registered_typefaces(descriptions, registered_typefaces))
        return false;
    for (auto const& description : descriptions)
        m_described_font_ids.set(description.id.value());
    return true;
}

void ContextRasterTargets::retain_only_fonts(ReadonlySpan<u64> font_ids, bool keep_described_fonts)
{
    if (!keep_described_fonts)
        m_described_font_ids.clear();
    if (m_described_font_ids.is_empty()) {
        m_raster_cache.forget_fonts(m_fonts.retain_only(font_ids));
        return;
    }

    // A stack preparation completion can present a frame between a font description and the list that uses it.
    Vector<u64> retained_ids { font_ids };
    for (auto id : m_described_font_ids)
        retained_ids.append(id);
    m_raster_cache.forget_fonts(m_fonts.retain_only(retained_ids.span()));
}

void ContextRasterTargets::retain_only_image_frames(ReadonlySpan<u64> image_frame_ids)
{
    m_raster_cache.forget_image_frames(m_image_frames.retain_only(image_frame_ids));
}

static RefPtr<Gfx::Font> fallback_font_of_overlay_labels(float font_size_in_points)
{
    static Optional<Utf16FlyString> s_system_sans_serif_family;
    auto& font_database = Gfx::FontDatabase::the();
    if (!s_system_sans_serif_family.has_value())
        s_system_sans_serif_family = font_database.resolve_family("sans-serif"sv, 400, 0);
    if (s_system_sans_serif_family.has_value()) {
        if (auto font = font_database.get(*s_system_sans_serif_family, font_size_in_points, 400, Gfx::FontWidth::Normal, 0))
            return font;
    }
    return font_database.get("SerenitySans"_utf16_fly_string, font_size_in_points, 400, Gfx::FontWidth::Normal, 0);
}

void ContextRasterTargets::shape_overlay_label(Optional<StringView> font_family, float font_size_in_points, double device_pixel_ratio, StringView text, void* receiver, void (*receive)(void*, RustFFI::FfiOverlayLabel const*))
{
    RefPtr<Gfx::Font> font;
    if (font_family.has_value())
        font = Gfx::FontDatabase::the().get(Utf16FlyString::from_utf8(*font_family), font_size_in_points, 400, Gfx::FontWidth::Normal, 0);
    if (!font)
        font = fallback_font_of_overlay_labels(font_size_in_points);
    if (!font)
        return;
    // Glyph shaping gives positions in units of 1/64 of a pixel, which are scaled to device pixels.
    auto* buffer = hb_buffer_create();
    ScopeGuard destroy_buffer = [&] { hb_buffer_destroy(buffer); };
    hb_buffer_add_utf8(buffer, text.characters_without_null_termination(), static_cast<int>(text.length()), 0, -1);
    hb_buffer_guess_segment_properties(buffer);
    hb_shape(font->harfbuzz_font(), buffer, nullptr, 0);
    unsigned glyph_count = 0;
    auto const* glyph_infos = hb_buffer_get_glyph_infos(buffer, &glyph_count);
    auto const* glyph_positions = hb_buffer_get_glyph_positions(buffer, &glyph_count);
    auto pixel_ratio = static_cast<float>(device_pixel_ratio);
    auto units_to_device_pixels = pixel_ratio / Gfx::text_shaping_resolution;
    Vector<u32> glyph_ids;
    Vector<float> glyph_x_positions;
    glyph_ids.ensure_capacity(glyph_count);
    glyph_x_positions.ensure_capacity(glyph_count);
    i64 advance = 0;
    for (unsigned i = 0; i < glyph_count; ++i) {
        glyph_ids.unchecked_append(glyph_infos[i].codepoint);
        glyph_x_positions.unchecked_append(static_cast<float>(advance + glyph_positions[i].x_offset) * units_to_device_pixels);
        advance += glyph_positions[i].x_advance;
    }
    auto const& metrics = font->pixel_metrics();
    RustFFI::FfiOverlayLabel label {
        .font_id = m_overlay_fonts.add(*font).value(),
        .glyph_ids = glyph_ids.span(),
        .glyph_x_positions = glyph_x_positions.span(),
        .width = static_cast<float>(advance) * units_to_device_pixels,
        .ascent = -metrics.ascent * pixel_ratio,
        .descent = metrics.descent * pixel_ratio,
        .font_ascent = metrics.ascent,
    };
    receive(receiver, &label);
}

bool ContextRasterTargets::set_drawn_video_sinks(ReadonlySpan<u64> scene_handles, ReadonlySpan<u64> previous_handles)
{
    m_scene_video_sinks.clear();
    for (auto handle : scene_handles)
        m_scene_video_sinks.set(Media::VideoSinkHandle { handle });
    auto drawn_video_sinks = m_scene_video_sinks;
    for (auto handle : previous_handles)
        drawn_video_sinks.set(Media::VideoSinkHandle { handle });
    bool changed = drawn_video_sinks.size() != m_drawn_video_sinks.size();
    for (auto handle : m_drawn_video_sinks) {
        if (drawn_video_sinks.contains(handle))
            continue;
        m_raster_cache.forget_video_sink(handle);
        changed = true;
    }
    if (!changed)
        return false;
    m_drawn_video_sinks = move(drawn_video_sinks);
    return true;
}

}
