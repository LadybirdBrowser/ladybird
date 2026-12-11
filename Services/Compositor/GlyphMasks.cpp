/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/BitCast.h>
#include <AK/Math.h>
#include <AK/StdLibExtras.h>
#include <AK/Vector.h>
#include <Compositor/FontSkia.h>
#include <Compositor/GlyphMasks.h>
#include <LibGfx/Font/Font.h>
#include <LibGfx/Rect.h>

#if defined(AK_OS_LINUX) && defined(USE_FONTCONFIG)
#    include <Compositor/GlyphMasksFreeType.h>
#    include <LibGfx/Font/FontTable.h>
#    include <LibGfx/Font/GlobalFontConfig.h>
#elif defined(AK_OS_MACOS)
#    include <Compositor/GlyphMasksCoreText.h>
#    include <Compositor/GlyphMasksFreeType.h>
#    include <LibGfx/Font/FontTable.h>
#elif defined(AK_OS_WINDOWS)
#    include <Compositor/GlyphMasksDirectWrite.h>
#    include <Compositor/GlyphMasksFreeType.h>
#    include <LibGfx/Font/FontTable.h>
#endif

namespace Compositor {

// The painter draws the glyphs of larger text as paths.
static constexpr float largest_text_size_drawn_from_masks = 255;

#if (defined(AK_OS_LINUX) && defined(USE_FONTCONFIG)) || defined(AK_OS_MACOS) || defined(AK_OS_WINDOWS)
static FreeTypeMaskSettings freetype_settings_of_run(Gfx::Font const&, RustFFI::FfiGlyphRun const&);
#endif

RustFFI::FfiGlyphRunFont describe_glyph_run_font(Gfx::Font const& font, RustFFI::FfiGlyphRun const& run)
{
    RustFFI::FfiGlyphRunFont result {};
    result.ascent = font.pixel_metrics().ascent;
    // A typeface without font data of its own is drawn only if the platform supplies a font object.
    auto const& typeface = font.typeface();
    if (font.is_invisible() || (!typeface.font_data_backing() && !typeface.is_core_text())) {
        result.drawing = RustFFI::GlyphRunDrawing::Nothing;
        return result;
    }
    bool has_color_glyphs = font_has_color_glyphs(font);
    // Where the rasterizer makes no LCD masks, the run draws gray coverage.
    [[maybe_unused]] bool draws_lcd_text = false;
#if defined(AK_OS_LINUX) && defined(USE_FONTCONFIG)
    draws_lcd_text = run.lcd && !has_color_glyphs && font_draws_lcd_text(font, run.scale);
#endif
    bool is_upright = run.matrix_skew_x == 0 && run.matrix_skew_y == 0 && run.matrix_scale_x > 0 && run.matrix_scale_y > 0;
    // NB: Masks in color are drawn at whole pixels of an upright matrix only.
    if (has_color_glyphs && !is_upright) {
        result.drawing = RustFFI::GlyphRunDrawing::ColorGlyphs;
        return result;
    }
    auto size = font.pixel_size() * run.scale;
    // NB: The y axis runs down, so a slant that tips the tops of the glyphs toward the end of the line is a negative skew.
    auto synthesis = font.synthesis();
    auto skew = synthesis.oblique_angle != 0 ? -AK::tan(AK::to_radians(synthesis.oblique_angle)) : 0.0f;
    // The longest that the matrix makes a unit of the font: the largest singular value of its linear part.
    auto a = run.matrix_scale_x;
    auto b = run.matrix_skew_y;
    auto c = run.matrix_skew_x;
    auto d = run.matrix_scale_y;
    auto sum_of_squares = a * a + b * b + c * c + d * d;
    auto determinant = a * d - b * c;
    auto largest_scale = is_upright
        ? max(a, d)
        : AK::sqrt((sum_of_squares + AK::sqrt(max(0.0f, sum_of_squares * sum_of_squares - 4 * determinant * determinant))) / 2);
    auto text_size_limit = has_color_glyphs ? static_cast<float>(largest_mask_side) : largest_text_size_drawn_from_masks;
    if (size * largest_scale * (1 + AK::abs(skew)) > text_size_limit) {
        result.drawing = RustFFI::GlyphRunDrawing::Paths;
        return result;
    }
    result.drawing = RustFFI::GlyphRunDrawing::Masks;
    if (draws_lcd_text)
        result.mask_format = RustFFI::GlyphMaskFormat::Lcd;
#if defined(AK_OS_MACOS)
    // The masks of system fonts depend on their color class. The masks of the fonts of fontconfig depend on the luminance class.
    if (font_rasterizer() == FontRasterizer::Platform)
        result.mask_color_key = core_text_smooths_glyphs(run.font_smoothing) ? RustFFI::GlyphMaskColorKey::TopTwoBitsOfChannels : RustFFI::GlyphMaskColorKey::Luminance;
    else
        result.mask_color_key = RustFFI::GlyphMaskColorKey::Luminance;
#else
    result.mask_color_key = RustFFI::GlyphMaskColorKey::Luminance;
#endif
    if (has_color_glyphs) {
        result.mask_format = RustFFI::GlyphMaskFormat::Color;
        result.mask_color_key = RustFFI::GlyphMaskColorKey::Rgb;
    }
    // NB: The text settings of the surfaces and the order of the parts of LCD pixels are the same for all runs.
    auto flags = static_cast<u32>(draws_lcd_text)
        | static_cast<u32>(synthesis.bold) << 1
        | static_cast<u32>(run.canvas_text) << 2
        | static_cast<u32>(to_underlying(result.mask_color_key)) << 3;
#if defined(AK_OS_LINUX) && defined(USE_FONTCONFIG)
    auto settings = freetype_settings_of_run(font, run);
    flags |= static_cast<u32>(to_underlying(settings.hinting_style)) << 5 | static_cast<u32>(settings.force_autohinting) << 7;
#elif defined(AK_OS_MACOS)
    flags |= static_cast<u32>(run.font_smoothing) << 5;
#endif
    auto face_id = typeface.id();
    auto font_instance_id = font.variation_settings().is_empty() && font.palette().is_default() ? 0 : font.id();
    u32 const strike[] = {
        static_cast<u32>(face_id),
        static_cast<u32>(face_id >> 32),
        static_cast<u32>(font_instance_id),
        static_cast<u32>(font_instance_id >> 32),
        bit_cast<u32>(size),
        bit_cast<u32>(skew),
        flags,
        bit_cast<u32>(run.matrix_scale_x),
        bit_cast<u32>(run.matrix_scale_y),
        bit_cast<u32>(run.matrix_skew_x),
        bit_cast<u32>(run.matrix_skew_y),
    };
    static_assert(sizeof(strike) == sizeof(result.strike));
    for (size_t i = 0; i < array_size(strike); ++i)
        result.strike[i] = strike[i];
    return result;
}

static Gfx::IntRect const unavailable_mask { 0, 0, -1, -1 };

#if (defined(AK_OS_LINUX) && defined(USE_FONTCONFIG)) || defined(AK_OS_MACOS) || defined(AK_OS_WINDOWS)
#    if defined(AK_OS_MACOS) || defined(AK_OS_WINDOWS)
struct RequestSubset {
    ReadonlySpan<size_t> indices;
    void* receiver;
    GlyphMaskReceiver receive;
};

static void receive_for_subset(void* receiver, size_t index, Gfx::IntRect rect, ReadonlyBytes bytes)
{
    auto& subset = *static_cast<RequestSubset*>(receiver);
    if (index < subset.indices.size())
        subset.receive(subset.receiver, subset.indices[index], rect, bytes);
}
#    endif

// Where FreeType leaves glyphs, the rasterizer of the platform makes their masks. The glyphs that are then left get no mask.
template<typename LeftOver>
static void receive_left_over_masks([[maybe_unused]] Gfx::Font const& font, [[maybe_unused]] RustFFI::FfiGlyphRun const& run, [[maybe_unused]] Gfx::Color color, [[maybe_unused]] ReadonlySpan<RustFFI::FfiGlyphMaskRequest> requests, Vector<LeftOver> const& left_over, void* receiver, GlyphMaskReceiver receive, [[maybe_unused]] bool in_color)
{
    if (left_over.is_empty())
        return;
#    if defined(AK_OS_MACOS) || defined(AK_OS_WINDOWS)
    if constexpr (IsSame<LeftOver, FreeTypeLeftOver>) {
        Vector<RustFFI::FfiGlyphMaskRequest> subset;
        Vector<size_t> indices;
        for (auto const& left : left_over) {
            subset.append(requests[left.request_index]);
            indices.append(left.request_index);
        }
        RequestSubset remap { indices.span(), receiver, receive };
#        if defined(AK_OS_MACOS)
        Vector<CoreTextLeftOver> remaining;
        auto make_with_core_text = in_color ? make_color_glyph_masks_with_core_text : make_glyph_masks_with_core_text;
        make_with_core_text(font, run, color, subset.span(), &remap, receive_for_subset, remaining);
#        else
        Vector<DirectWriteLeftOver> remaining;
        auto make_with_direct_write = in_color ? make_color_glyph_masks_with_direct_write : make_glyph_masks_with_direct_write;
        make_with_direct_write(font, run, color, subset.span(), &remap, receive_for_subset, remaining);
#        endif
        for (auto const& left : remaining)
            receive(receiver, indices[left.request_index], unavailable_mask, {});
        return;
    }
#    endif
    for (auto const& left : left_over)
        receive(receiver, left.request_index, unavailable_mask, {});
}
#endif

#if (defined(AK_OS_LINUX) && defined(USE_FONTCONFIG)) || defined(AK_OS_MACOS) || defined(AK_OS_WINDOWS)
static FreeTypeMaskSettings freetype_settings_of_run([[maybe_unused]] Gfx::Font const& font, RustFFI::FfiGlyphRun const& run)
{
#    if defined(AK_OS_LINUX)
    auto options = font_rendering_options(font, run.scale);
    bool for_tests = uses_test_font_rendering();
#    else
    // Without fontconfig, the surfaces have the text settings of tests.
    Gfx::FontRenderingOptions options;
    bool for_tests = true;
#    endif
    if (run.canvas_text) {
        options.hinting_style = Gfx::FontHintingStyle::None;
        options.force_autohinting = false;
    }
    return {
        .hinting_style = options.hinting_style,
        .force_autohinting = options.force_autohinting,
        .for_tests = for_tests,
    };
}

static bool make_glyph_masks_from_freetype(Gfx::Font const& font, RustFFI::FfiGlyphRun const& run, Gfx::Color color, ReadonlySpan<RustFFI::FfiGlyphMaskRequest> requests, bool in_color, void* receiver, GlyphMaskReceiver receive)
{
#    if defined(AK_OS_MACOS) || defined(AK_OS_WINDOWS)
    if (font_rasterizer() != FontRasterizer::FreeType)
        return false;
#    endif
    Vector<FreeTypeLeftOver> left_over;
    if (in_color) {
        make_color_glyph_masks_with_freetype(font, run, color, requests, receiver, receive, left_over);
    } else {
        auto settings = freetype_settings_of_run(font, run);
#    if defined(AK_OS_LINUX)
        if (run.lcd) {
            auto order = lcd_subpixel_order();
            make_lcd_glyph_masks_with_freetype(font, run, settings, order == Gfx::FontSubpixelOrder::None ? Gfx::FontSubpixelOrder::RGB : order, color, requests, receiver, receive, left_over);
        } else
#    endif
        {
            make_glyph_masks_with_freetype(font, run, settings, color, requests, receiver, receive, left_over);
        }
    }
    receive_left_over_masks(font, run, color, requests, left_over, receiver, receive, in_color);
    return true;
}
#endif

#if defined(AK_OS_MACOS)
static bool make_glyph_masks_from_core_text(Gfx::Font const& font, RustFFI::FfiGlyphRun const& run, Gfx::Color color, ReadonlySpan<RustFFI::FfiGlyphMaskRequest> requests, bool in_color, void* receiver, GlyphMaskReceiver receive)
{
    if (font_rasterizer() != FontRasterizer::Platform)
        return false;
    auto* make_with_core_text = in_color ? make_color_glyph_masks_with_core_text : make_glyph_masks_with_core_text;
    Vector<CoreTextLeftOver> left_over;
    make_with_core_text(font, run, color, requests, receiver, receive, left_over);
    receive_left_over_masks(font, run, color, requests, left_over, receiver, receive, in_color);
    return true;
}
#elif defined(AK_OS_WINDOWS)
static bool make_glyph_masks_from_direct_write(Gfx::Font const& font, RustFFI::FfiGlyphRun const& run, Gfx::Color color, ReadonlySpan<RustFFI::FfiGlyphMaskRequest> requests, bool in_color, void* receiver, GlyphMaskReceiver receive)
{
    if (font_rasterizer() != FontRasterizer::Platform)
        return false;
    auto* make_with_direct_write = in_color ? make_color_glyph_masks_with_direct_write : make_glyph_masks_with_direct_write;
    Vector<DirectWriteLeftOver> left_over;
    make_with_direct_write(font, run, color, requests, receiver, receive, left_over);
    receive_left_over_masks(font, run, color, requests, left_over, receiver, receive, in_color);
    return true;
}
#endif

u8 const default_text_coverage[8][256] = {
    { 0, 1, 1, 2, 3, 3, 4, 5, 5, 6, 7, 7, 8, 9, 9, 10, 11, 11, 12, 13, 13, 14, 15, 15, 16, 17, 17, 18, 19, 19, 20, 21, 21, 22, 23, 23, 24, 25, 26, 26, 27, 28, 28, 29, 30, 30, 31, 32, 32, 33, 34, 34, 35, 36, 37, 37, 38, 39, 39, 40, 41, 41, 42, 43, 44, 44, 45, 46, 46, 47, 48, 48, 49, 50, 51, 51, 52, 53, 53, 54, 55, 56, 56, 57, 58, 59, 59, 60, 61, 61, 62, 63, 64, 64, 65, 66, 67, 67, 68, 69, 69, 70, 71, 72, 72, 73, 74, 75, 75, 76, 77, 78, 78, 79, 80, 81, 81, 82, 83, 84, 85, 85, 86, 87, 88, 88, 89, 90, 91, 92, 92, 93, 94, 95, 95, 96, 97, 98, 99, 99, 100, 101, 102, 103, 103, 104, 105, 106, 107, 108, 108, 109, 110, 111, 112, 113, 113, 114, 115, 116, 117, 118, 118, 119, 120, 121, 122, 123, 124, 125, 125, 126, 127, 128, 129, 130, 131, 132, 133, 133, 134, 135, 136, 137, 138, 139, 140, 141, 142, 143, 144, 145, 146, 147, 148, 149, 150, 151, 152, 153, 154, 155, 156, 157, 158, 159, 160, 161, 162, 163, 164, 166, 167, 168, 169, 170, 171, 173, 174, 175, 176, 177, 179, 180, 181, 183, 184, 185, 187, 188, 190, 191, 192, 194, 196, 197, 199, 200, 202, 204, 206, 208, 210, 212, 214, 216, 218, 221, 224, 226, 230, 233, 237, 242, 249, 255 },
    { 0, 1, 1, 2, 3, 4, 4, 5, 6, 6, 7, 8, 8, 9, 10, 11, 11, 12, 13, 13, 14, 15, 16, 16, 17, 18, 18, 19, 20, 21, 21, 22, 23, 24, 24, 25, 26, 26, 27, 28, 29, 29, 30, 31, 32, 32, 33, 34, 35, 35, 36, 37, 38, 38, 39, 40, 40, 41, 42, 43, 43, 44, 45, 46, 46, 47, 48, 49, 50, 50, 51, 52, 53, 53, 54, 55, 56, 56, 57, 58, 59, 60, 60, 61, 62, 63, 63, 64, 65, 66, 67, 67, 68, 69, 70, 71, 71, 72, 73, 74, 75, 75, 76, 77, 78, 79, 79, 80, 81, 82, 83, 83, 84, 85, 86, 87, 88, 88, 89, 90, 91, 92, 93, 93, 94, 95, 96, 97, 98, 98, 99, 100, 101, 102, 103, 104, 105, 105, 106, 107, 108, 109, 110, 111, 112, 112, 113, 114, 115, 116, 117, 118, 119, 120, 121, 122, 122, 123, 124, 125, 126, 127, 128, 129, 130, 131, 132, 133, 134, 135, 136, 137, 138, 139, 140, 141, 142, 143, 144, 145, 146, 147, 148, 149, 150, 151, 152, 153, 154, 155, 156, 157, 158, 159, 160, 161, 163, 164, 165, 166, 167, 168, 169, 170, 172, 173, 174, 175, 176, 178, 179, 180, 181, 183, 184, 185, 186, 188, 189, 190, 192, 193, 194, 196, 197, 198, 200, 201, 203, 204, 206, 207, 209, 210, 212, 214, 215, 217, 219, 220, 222, 224, 226, 228, 229, 231, 233, 236, 238, 240, 242, 245, 247, 250, 252, 255 },
    { 0, 1, 2, 2, 3, 4, 5, 6, 6, 7, 8, 9, 10, 10, 11, 12, 13, 14, 14, 15, 16, 17, 18, 18, 19, 20, 21, 22, 23, 23, 24, 25, 26, 27, 27, 28, 29, 30, 31, 32, 32, 33, 34, 35, 36, 37, 37, 38, 39, 40, 41, 42, 42, 43, 44, 45, 46, 47, 47, 48, 49, 50, 51, 52, 53, 53, 54, 55, 56, 57, 58, 58, 59, 60, 61, 62, 63, 64, 65, 65, 66, 67, 68, 69, 70, 71, 72, 72, 73, 74, 75, 76, 77, 78, 79, 79, 80, 81, 82, 83, 84, 85, 86, 87, 88, 88, 89, 90, 91, 92, 93, 94, 95, 96, 97, 98, 98, 99, 100, 101, 102, 103, 104, 105, 106, 107, 108, 109, 110, 111, 111, 112, 113, 114, 115, 116, 117, 118, 119, 120, 121, 122, 123, 124, 125, 126, 127, 128, 129, 130, 131, 132, 133, 134, 135, 136, 137, 138, 139, 140, 141, 142, 143, 144, 145, 146, 147, 148, 149, 150, 151, 152, 153, 154, 155, 156, 157, 158, 159, 160, 161, 163, 164, 165, 166, 167, 168, 169, 170, 171, 172, 173, 175, 176, 177, 178, 179, 180, 181, 182, 183, 185, 186, 187, 188, 189, 190, 192, 193, 194, 195, 196, 197, 199, 200, 201, 202, 204, 205, 206, 207, 208, 210, 211, 212, 213, 215, 216, 217, 219, 220, 221, 222, 224, 225, 226, 228, 229, 231, 232, 233, 235, 236, 237, 239, 240, 242, 243, 245, 246, 247, 249, 250, 252, 253, 255 },
    { 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47, 48, 49, 50, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 62, 63, 64, 65, 66, 67, 68, 69, 70, 71, 72, 73, 74, 75, 76, 77, 78, 79, 80, 81, 82, 83, 84, 85, 86, 87, 88, 89, 90, 91, 92, 93, 94, 95, 96, 97, 98, 99, 100, 101, 102, 103, 104, 105, 106, 107, 108, 109, 110, 111, 112, 113, 114, 115, 116, 117, 118, 119, 120, 121, 122, 123, 124, 125, 126, 127, 128, 129, 130, 131, 132, 133, 134, 135, 136, 137, 138, 139, 140, 141, 142, 143, 144, 145, 146, 147, 148, 149, 150, 151, 152, 153, 154, 155, 156, 157, 158, 159, 160, 161, 162, 163, 164, 165, 166, 167, 168, 169, 170, 171, 172, 173, 174, 175, 176, 177, 178, 179, 180, 181, 182, 183, 184, 185, 186, 187, 188, 189, 190, 191, 192, 193, 194, 195, 196, 197, 198, 199, 200, 201, 202, 203, 204, 205, 206, 207, 208, 210, 211, 212, 213, 214, 215, 216, 217, 218, 219, 220, 221, 222, 223, 224, 225, 226, 227, 228, 229, 230, 231, 232, 233, 234, 235, 236, 237, 238, 239, 240, 241, 243, 244, 245, 246, 247, 248, 249, 250, 251, 252, 253, 254, 255 },
    { 0, 1, 3, 4, 5, 7, 8, 9, 10, 12, 13, 14, 15, 17, 18, 19, 21, 22, 23, 24, 26, 27, 28, 29, 31, 32, 33, 34, 35, 37, 38, 39, 40, 41, 43, 44, 45, 46, 47, 49, 50, 51, 52, 53, 55, 56, 57, 58, 59, 60, 62, 63, 64, 65, 66, 67, 68, 70, 71, 72, 73, 74, 75, 76, 77, 79, 80, 81, 82, 83, 84, 85, 86, 87, 89, 90, 91, 92, 93, 94, 95, 96, 97, 98, 99, 100, 101, 103, 104, 105, 106, 107, 108, 109, 110, 111, 112, 113, 114, 115, 116, 117, 118, 119, 120, 121, 122, 123, 124, 125, 126, 127, 128, 129, 130, 131, 132, 133, 134, 135, 136, 137, 138, 139, 140, 141, 142, 143, 144, 145, 146, 147, 148, 149, 150, 151, 152, 153, 154, 155, 156, 157, 158, 159, 160, 161, 162, 163, 164, 164, 165, 166, 167, 168, 169, 170, 171, 172, 173, 174, 175, 176, 177, 177, 178, 179, 180, 181, 182, 183, 184, 185, 186, 186, 187, 188, 189, 190, 191, 192, 193, 194, 195, 195, 196, 197, 198, 199, 200, 201, 202, 202, 203, 204, 205, 206, 207, 208, 208, 209, 210, 211, 212, 213, 214, 214, 215, 216, 217, 218, 219, 219, 220, 221, 222, 223, 224, 224, 225, 226, 227, 228, 229, 229, 230, 231, 232, 233, 234, 234, 235, 236, 237, 238, 238, 239, 240, 241, 242, 242, 243, 244, 245, 246, 246, 247, 248, 249, 250, 250, 251, 252, 253, 253, 254, 255 },
    { 0, 2, 4, 6, 8, 10, 12, 14, 16, 18, 19, 21, 23, 25, 26, 28, 30, 32, 33, 35, 37, 38, 40, 41, 43, 45, 46, 48, 49, 51, 52, 54, 55, 57, 58, 59, 61, 62, 64, 65, 67, 68, 69, 71, 72, 73, 75, 76, 77, 79, 80, 81, 82, 84, 85, 86, 87, 89, 90, 91, 92, 94, 95, 96, 97, 98, 99, 101, 102, 103, 104, 105, 106, 107, 109, 110, 111, 112, 113, 114, 115, 116, 117, 118, 119, 120, 122, 123, 124, 125, 126, 127, 128, 129, 130, 131, 132, 133, 134, 135, 136, 137, 138, 139, 140, 141, 142, 143, 144, 145, 145, 146, 147, 148, 149, 150, 151, 152, 153, 154, 155, 156, 157, 157, 158, 159, 160, 161, 162, 163, 164, 165, 165, 166, 167, 168, 169, 170, 171, 171, 172, 173, 174, 175, 176, 176, 177, 178, 179, 180, 181, 181, 182, 183, 184, 185, 185, 186, 187, 188, 189, 189, 190, 191, 192, 193, 193, 194, 195, 196, 196, 197, 198, 199, 200, 200, 201, 202, 203, 203, 204, 205, 206, 206, 207, 208, 208, 209, 210, 211, 211, 212, 213, 214, 214, 215, 216, 216, 217, 218, 219, 219, 220, 221, 221, 222, 223, 223, 224, 225, 226, 226, 227, 228, 228, 229, 230, 230, 231, 232, 232, 233, 234, 234, 235, 236, 236, 237, 238, 238, 239, 240, 240, 241, 242, 242, 243, 244, 244, 245, 246, 246, 247, 247, 248, 249, 249, 250, 251, 251, 252, 253, 253, 254, 254, 255 },
    { 0, 4, 8, 12, 16, 19, 22, 25, 28, 31, 33, 36, 38, 41, 43, 45, 47, 50, 52, 54, 56, 58, 60, 61, 63, 65, 67, 69, 70, 72, 74, 75, 77, 78, 80, 82, 83, 85, 86, 87, 89, 90, 92, 93, 94, 96, 97, 98, 100, 101, 102, 104, 105, 106, 107, 108, 110, 111, 112, 113, 114, 115, 117, 118, 119, 120, 121, 122, 123, 124, 125, 126, 127, 128, 130, 131, 132, 133, 134, 135, 136, 137, 138, 138, 139, 140, 141, 142, 143, 144, 145, 146, 147, 148, 149, 150, 151, 151, 152, 153, 154, 155, 156, 157, 158, 158, 159, 160, 161, 162, 163, 163, 164, 165, 166, 167, 167, 168, 169, 170, 171, 171, 172, 173, 174, 175, 175, 176, 177, 178, 178, 179, 180, 181, 181, 182, 183, 184, 184, 185, 186, 186, 187, 188, 189, 189, 190, 191, 191, 192, 193, 194, 194, 195, 196, 196, 197, 198, 198, 199, 200, 200, 201, 202, 202, 203, 204, 204, 205, 206, 206, 207, 208, 208, 209, 209, 210, 211, 211, 212, 213, 213, 214, 215, 215, 216, 216, 217, 218, 218, 219, 219, 220, 221, 221, 222, 222, 223, 224, 224, 225, 225, 226, 227, 227, 228, 228, 229, 229, 230, 231, 231, 232, 232, 233, 233, 234, 235, 235, 236, 236, 237, 237, 238, 239, 239, 240, 240, 241, 241, 242, 242, 243, 243, 244, 245, 245, 246, 246, 247, 247, 248, 248, 249, 249, 250, 250, 251, 251, 252, 252, 253, 253, 254, 254, 255 },
    { 0, 13, 22, 28, 34, 38, 42, 46, 50, 53, 56, 59, 61, 64, 66, 69, 71, 73, 75, 77, 79, 81, 83, 85, 86, 88, 90, 92, 93, 95, 96, 98, 99, 101, 102, 104, 105, 106, 108, 109, 110, 112, 113, 114, 115, 117, 118, 119, 120, 121, 122, 124, 125, 126, 127, 128, 129, 130, 131, 132, 133, 134, 135, 136, 137, 138, 139, 140, 141, 142, 143, 144, 145, 146, 147, 148, 148, 149, 150, 151, 152, 153, 154, 155, 155, 156, 157, 158, 159, 159, 160, 161, 162, 163, 163, 164, 165, 166, 167, 167, 168, 169, 170, 170, 171, 172, 173, 173, 174, 175, 175, 176, 177, 178, 178, 179, 180, 180, 181, 182, 182, 183, 184, 185, 185, 186, 187, 187, 188, 189, 189, 190, 190, 191, 192, 192, 193, 194, 194, 195, 196, 196, 197, 197, 198, 199, 199, 200, 200, 201, 202, 202, 203, 203, 204, 205, 205, 206, 206, 207, 208, 208, 209, 209, 210, 210, 211, 212, 212, 213, 213, 214, 214, 215, 215, 216, 216, 217, 218, 218, 219, 219, 220, 220, 221, 221, 222, 222, 223, 223, 224, 224, 225, 226, 226, 227, 227, 228, 228, 229, 229, 230, 230, 231, 231, 232, 232, 233, 233, 234, 234, 235, 235, 236, 236, 237, 237, 238, 238, 238, 239, 239, 240, 240, 241, 241, 242, 242, 243, 243, 244, 244, 245, 245, 246, 246, 246, 247, 247, 248, 248, 249, 249, 250, 250, 251, 251, 251, 252, 252, 253, 253, 254, 254, 255, 255 },
};

unsigned luminance_class_of(Gfx::Color color)
{
    auto widened = [](u8 channel) {
        unsigned top = channel >> 5;
        return top << 5 | top << 2 | top >> 1;
    };
    return ((54 * widened(color.red()) + 183 * widened(color.green()) + 19 * widened(color.blue())) >> 8) >> 5;
}

RustFFI::FfiTextCoverage canvas_text_coverage(Gfx::Color color)
{
    auto color_class = luminance_class_of(color);
#if defined(AK_OS_LINUX) && defined(USE_FONTCONFIG)
    auto table = freetype_text_coverage(uses_test_font_rendering(), color_class);
#else
    ReadonlyBytes table { default_text_coverage[color_class], 256 };
#endif
    RustFFI::FfiTextCoverage result;
    table.copy_to({ result.values, sizeof(result.values) });
    return result;
}

void make_glyph_masks(Gfx::Font const& font, [[maybe_unused]] RustFFI::FfiGlyphRun const& run, [[maybe_unused]] Gfx::Color color, ReadonlySpan<RustFFI::FfiGlyphMaskRequest> requests, void* receiver, GlyphMaskReceiver receive)
{
    [[maybe_unused]] bool in_color = font_has_color_glyphs(font);
#if defined(AK_OS_MACOS)
    if (make_glyph_masks_from_core_text(font, run, color, requests, in_color, receiver, receive))
        return;
#elif defined(AK_OS_WINDOWS)
    if (make_glyph_masks_from_direct_write(font, run, color, requests, in_color, receiver, receive))
        return;
#endif
#if (defined(AK_OS_LINUX) && defined(USE_FONTCONFIG)) || defined(AK_OS_MACOS) || defined(AK_OS_WINDOWS)
    if (make_glyph_masks_from_freetype(font, run, color, requests, in_color, receiver, receive))
        return;
#endif
    for (size_t i = 0; i < requests.size(); ++i)
        receive(receiver, i, unavailable_mask, {});
}

}
