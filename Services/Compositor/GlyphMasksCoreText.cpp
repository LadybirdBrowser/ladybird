/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Math.h>
#include <AK/NeverDestroyed.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/ScopeGuard.h>
#include <AK/TypeCasts.h>
#include <Compositor/GlyphMasksCoreText.h>
#include <LibCompositing/DisplayList/DisplayListResources.h>
#include <LibGfx/Font/Font.h>
#include <LibGfx/Font/Typeface.h>
#include <LibGfx/Font/TypefaceCoreText.h>
#include <LibGfx/Rect.h>

#include <CoreGraphics/CoreGraphics.h>
#include <CoreText/CoreText.h>

namespace Compositor {

static constexpr u8 smoothed_color_classes[4][4][4] = {
    { { 0, 0, 0, 0 }, { 0, 0, 0, 1 }, { 1, 1, 1, 1 }, { 2, 2, 2, 2 } },
    { { 0, 0, 0, 0 }, { 1, 1, 1, 1 }, { 1, 1, 2, 2 }, { 2, 2, 2, 2 } },
    { { 0, 0, 0, 0 }, { 1, 1, 1, 1 }, { 2, 2, 2, 2 }, { 2, 2, 3, 3 } },
    { { 0, 0, 0, 0 }, { 1, 1, 1, 1 }, { 2, 2, 2, 2 }, { 3, 3, 3, 3 } },
};

// Light text gets thicker, so that text keeps its weight where it is blended with its background in sRGB.
static constexpr u8 smoothed_coverage[4][256] = {
    { 0, 1, 2, 3, 4, 4, 5, 6, 7, 8, 9, 10, 10, 11, 12, 13, 14, 15, 16, 17, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 36, 37, 39, 39, 40, 41, 42, 43, 44, 45, 46, 46, 47, 49, 49, 50, 51, 52, 53, 54, 55, 56, 56, 58, 58, 59, 60, 61, 62, 63, 64, 65, 66, 67, 68, 68, 70, 70, 72, 73, 73, 75, 75, 76, 77, 78, 79, 80, 81, 82, 83, 84, 85, 85, 87, 88, 88, 89, 91, 92, 92, 93, 94, 96, 96, 97, 98, 99, 100, 101, 102, 103, 104, 105, 106, 107, 107, 108, 109, 111, 112, 113, 114, 115, 116, 117, 118, 119, 120, 121, 122, 123, 124, 125, 126, 126, 127, 128, 129, 130, 131, 133, 134, 135, 136, 136, 137, 138, 140, 141, 142, 142, 143, 145, 146, 147, 147, 149, 150, 151, 151, 153, 154, 156, 156, 157, 159, 159, 160, 162, 162, 163, 165, 165, 167, 169, 169, 170, 170, 172, 174, 174, 176, 176, 178, 178, 180, 180, 182, 182, 184, 184, 186, 186, 189, 189, 191, 191, 194, 194, 196, 196, 196, 199, 199, 202, 202, 202, 205, 205, 205, 209, 209, 209, 213, 213, 213, 217, 217, 217, 217, 221, 221, 221, 221, 227, 227, 227, 227, 233, 233, 233, 233, 233, 233, 242, 242, 242, 242, 242, 242, 242, 242, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255 },
    { 0, 1, 2, 3, 4, 5, 6, 7, 8, 10, 11, 12, 12, 13, 14, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 35, 35, 36, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47, 48, 49, 50, 52, 52, 54, 54, 56, 57, 58, 59, 60, 61, 62, 63, 64, 65, 66, 67, 68, 70, 70, 72, 73, 74, 75, 76, 77, 79, 79, 80, 82, 82, 84, 85, 86, 87, 88, 89, 90, 91, 92, 94, 95, 95, 97, 98, 99, 100, 101, 102, 103, 104, 106, 107, 108, 109, 109, 111, 112, 113, 114, 115, 116, 118, 119, 120, 121, 122, 123, 124, 125, 126, 127, 129, 130, 131, 132, 133, 134, 136, 137, 138, 139, 140, 141, 142, 143, 145, 146, 146, 147, 148, 149, 151, 152, 153, 154, 156, 157, 157, 158, 160, 161, 162, 164, 164, 165, 167, 168, 169, 169, 171, 172, 174, 174, 175, 177, 179, 179, 180, 182, 182, 183, 185, 185, 187, 188, 188, 190, 192, 192, 194, 194, 196, 198, 198, 200, 200, 202, 202, 204, 204, 206, 206, 208, 208, 210, 210, 212, 212, 215, 215, 217, 217, 219, 219, 219, 222, 222, 225, 225, 225, 227, 227, 227, 230, 230, 230, 233, 233, 233, 236, 236, 236, 236, 240, 240, 240, 240, 243, 243, 243, 243, 247, 247, 247, 247, 247, 247, 251, 251, 251, 251, 251, 251, 251, 251, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255 },
    { 0, 1, 3, 4, 5, 6, 8, 9, 10, 12, 13, 14, 15, 16, 18, 19, 21, 22, 23, 25, 25, 27, 28, 30, 31, 32, 33, 35, 36, 37, 38, 40, 41, 43, 43, 45, 46, 48, 49, 50, 52, 52, 54, 55, 56, 58, 59, 60, 62, 63, 64, 66, 66, 68, 70, 70, 72, 73, 74, 75, 77, 78, 79, 80, 82, 83, 85, 85, 87, 88, 90, 91, 92, 93, 95, 96, 97, 99, 99, 101, 102, 103, 105, 106, 107, 109, 110, 111, 112, 113, 114, 116, 117, 118, 119, 121, 122, 123, 124, 126, 127, 128, 129, 130, 132, 133, 134, 135, 136, 138, 140, 141, 142, 143, 144, 145, 146, 147, 148, 150, 152, 153, 154, 155, 156, 157, 159, 160, 161, 162, 163, 165, 166, 167, 168, 169, 169, 171, 172, 173, 174, 176, 177, 178, 179, 181, 181, 182, 183, 185, 186, 187, 187, 189, 190, 191, 193, 193, 194, 196, 197, 197, 198, 200, 201, 201, 203, 204, 204, 206, 207, 207, 209, 210, 210, 212, 213, 213, 215, 215, 216, 218, 218, 219, 219, 221, 221, 223, 223, 224, 224, 226, 226, 228, 228, 229, 229, 231, 231, 233, 233, 234, 234, 234, 236, 236, 238, 238, 238, 240, 240, 240, 242, 242, 242, 243, 243, 243, 245, 245, 245, 245, 247, 247, 247, 247, 249, 249, 249, 249, 251, 251, 251, 251, 251, 251, 253, 253, 253, 253, 253, 253, 253, 253, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255 },
    { 0, 2, 3, 5, 7, 8, 10, 12, 14, 15, 17, 19, 20, 21, 23, 25, 27, 28, 30, 32, 33, 34, 36, 38, 40, 42, 42, 44, 46, 48, 49, 51, 52, 54, 55, 57, 59, 60, 61, 63, 65, 66, 68, 70, 71, 72, 74, 75, 77, 79, 80, 82, 83, 85, 87, 87, 89, 90, 92, 93, 95, 96, 98, 99, 101, 102, 104, 105, 107, 108, 110, 111, 112, 113, 115, 116, 117, 119, 120, 122, 123, 124, 126, 127, 128, 130, 131, 132, 134, 135, 136, 138, 139, 140, 142, 144, 145, 146, 147, 149, 150, 151, 152, 153, 155, 156, 157, 158, 159, 160, 162, 163, 164, 165, 167, 168, 169, 170, 171, 172, 174, 175, 176, 177, 178, 179, 180, 182, 183, 184, 185, 186, 187, 188, 189, 190, 190, 191, 192, 194, 195, 196, 197, 198, 199, 200, 200, 201, 202, 204, 205, 206, 206, 207, 208, 209, 210, 210, 211, 213, 214, 214, 215, 216, 217, 217, 218, 219, 219, 221, 222, 222, 223, 224, 224, 225, 226, 226, 228, 228, 229, 230, 230, 231, 231, 232, 232, 233, 233, 235, 235, 236, 236, 237, 237, 238, 238, 239, 239, 241, 241, 242, 242, 242, 243, 243, 244, 244, 244, 245, 245, 245, 247, 247, 247, 248, 248, 248, 249, 249, 249, 249, 250, 250, 250, 250, 251, 251, 251, 251, 253, 253, 253, 253, 253, 253, 254, 254, 254, 254, 254, 254, 254, 254, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255 },
};

static constexpr size_t most_faces = 32;
static constexpr size_t most_run_fonts_per_face = 8;

namespace {

struct RunFont {
    float size { 0 };
    float skew { 0 };
    bool in_color { false };
    CTFontRef font { nullptr };
    u64 last_use { 0 };
};

struct FontOfRun {
    CTFontRef font { nullptr };
    bool has_bitmap_strikes { false };
};

struct CachedFace {
    AK_MAKE_NONCOPYABLE(CachedFace);
    AK_MAKE_NONMOVABLE(CachedFace);
    AK_ALLOC_WITH_KMALLOC;

public:
    CachedFace() = default;
    ~CachedFace()
    {
        for (auto& run_font : run_fonts)
            CFRelease(run_font.font);
        if (font)
            CFRelease(font);
        if (typeface_font)
            CFRelease(typeface_font);
    }

    // What names the face, which the entry keeps alive: the font data, or else the system font of the typeface.
    RefPtr<Gfx::Typeface::FontDataBacking> backing;
    CTFontRef typeface_font { nullptr };
    u32 collection_index { 0 };
    Vector<Gfx::FontVariationAxis> axes;
    CTFontRef font { nullptr };
    bool has_bitmap_strikes { false };
    Optional<CoreTextMaskFallback> failure;
    Vector<RunFont, most_run_fonts_per_face> run_fonts;
    u64 last_use { 0 };
};

// Installed fonts with bitmap glyphs are opened by name. System fonts without data are used as they are. Returns null
// with the reason if no font can be opened.
CTFontRef create_typeface_font(Gfx::Typeface const& typeface, CoreTextMaskFallback& reason)
{
    if (auto const* core_text_typeface = as_if<Gfx::TypefaceCoreText>(typeface))
        return static_cast<CTFontRef>(CFRetain(core_text_typeface->core_text_font()));
    if (typeface.system_font_identifier().has_value() && Gfx::typeface_has_bitmap_glyphs(typeface)) {
        if (auto postscript_name = typeface.postscript_name(); postscript_name.has_value()) {
            if (auto installed = Gfx::TypefaceCoreText::try_load_postscript_name(*postscript_name); !installed.is_error())
                return static_cast<CTFontRef>(CFRetain(installed.value()->core_text_font()));
        }
    }
    auto backing = typeface.font_data_backing();
    if (!backing) {
        reason = CoreTextMaskFallback::NoFont;
        return nullptr;
    }
    auto* font = Gfx::create_core_text_font_from_data(backing.release_nonnull(), typeface.font_data(), typeface.collection_index());
    if (!font)
        reason = CoreTextMaskFallback::FaceNotLoaded;
    return font;
}

class FaceCache {
public:
    static FaceCache& the()
    {
        static NeverDestroyed<FaceCache> cache;
        return *cache;
    }

    Optional<FontOfRun> run_font(Gfx::Font const& font, float size, float skew, bool in_color, CoreTextMaskFallback& reason)
    {
        auto* found = face_of(font, reason);
        if (!found)
            return {};
        auto& entry = *found;
        ++m_clock;
        entry.last_use = m_clock;
        for (auto& run_font : entry.run_fonts) {
            if (run_font.size == size && run_font.skew == skew && run_font.in_color == in_color) {
                run_font.last_use = m_clock;
                return FontOfRun { run_font.font, entry.has_bitmap_strikes };
            }
        }
        // Outlines are drawn from the font at its own size to preserve optical sizing. Bitmap glyphs are drawn from a font at
        // the size that selects the strike.
        auto own_size = CTFontGetSize(entry.font);
        CTFontRef copy = nullptr;
        if (in_color) {
            copy = CTFontCreateCopyWithAttributes(entry.font, size, nullptr, nullptr);
        } else {
            auto scale = size / own_size;
            // The font API's y axis runs up, so the skew from the y-down transform changes sign.
            auto matrix = CGAffineTransformMake(scale, 0, -skew * scale, scale, 0, 0);
            copy = CTFontCreateCopyWithAttributes(entry.font, own_size, &matrix, nullptr);
        }
        if (!copy) {
            reason = CoreTextMaskFallback::FaceNotLoaded;
            return {};
        }
        if (entry.run_fonts.size() == most_run_fonts_per_face) {
            size_t oldest = 0;
            for (size_t i = 1; i < entry.run_fonts.size(); ++i) {
                if (entry.run_fonts[i].last_use < entry.run_fonts[oldest].last_use)
                    oldest = i;
            }
            CFRelease(entry.run_fonts[oldest].font);
            entry.run_fonts.remove(oldest);
        }
        entry.run_fonts.append({ .size = size, .skew = skew, .in_color = in_color, .font = copy, .last_use = m_clock });
        return FontOfRun { copy, entry.has_bitmap_strikes };
    }

private:
    friend class AK::NeverDestroyed<FaceCache>;

    FaceCache() = default;

    CachedFace* face_of(Gfx::Font const& font, CoreTextMaskFallback& reason)
    {
        auto const& typeface = font.typeface();
        auto backing = typeface.font_data_backing();
        CTFontRef typeface_font = nullptr;
        if (auto const* core_text_typeface = as_if<Gfx::TypefaceCoreText>(typeface))
            typeface_font = core_text_typeface->core_text_font();
        auto axes = font.variation_settings().to_sorted_list();
        for (auto& entry : m_faces) {
            if (entry->backing.ptr() != backing.ptr() || entry->typeface_font != typeface_font || entry->collection_index != typeface.collection_index() || entry->axes != axes)
                continue;
            if (entry->failure.has_value()) {
                reason = *entry->failure;
                return nullptr;
            }
            return entry.ptr();
        }

        auto entry = make<CachedFace>();
        entry->backing = backing;
        entry->typeface_font = typeface_font ? static_cast<CTFontRef>(CFRetain(typeface_font)) : nullptr;
        entry->collection_index = typeface.collection_index();
        entry->axes = move(axes);
        auto failure = CoreTextMaskFallback::FaceNotLoaded;
        if (auto* base = create_typeface_font(typeface, failure)) {
            entry->font = Gfx::create_core_text_font_with_variations(base, CTFontGetSize(base), entry->axes.span());
            CFRelease(base);
            if (!entry->font) {
                entry->failure = CoreTextMaskFallback::FaceNotLoaded;
            } else if (auto table = CTFontCopyTable(entry->font, kCTFontTableSbix, kCTFontTableOptionNoOptions)) {
                entry->has_bitmap_strikes = true;
                CFRelease(table);
            }
        } else {
            entry->failure = failure;
        }
        if (m_faces.size() == most_faces) {
            size_t oldest = 0;
            for (size_t i = 1; i < m_faces.size(); ++i) {
                if (m_faces[i]->last_use < m_faces[oldest]->last_use)
                    oldest = i;
            }
            m_faces.remove(oldest);
        }
        m_faces.append(move(entry));
        auto& added = *m_faces.last();
        if (added.failure.has_value()) {
            reason = *added.failure;
            return nullptr;
        }
        return &added;
    }

    Vector<NonnullOwnPtr<CachedFace>> m_faces;
    u64 m_clock { 0 };
};

// Glyphs whose pixels are larger than this on a side are drawn into a context of their own, so that the kept one stays
// small.
static constexpr int largest_kept_context_side = 256;

// The pixels that glyphs are drawn into with the context over them, which are kept while the glyphs fit, and the mask
// that is lent to the receiver.
struct Scratch {
    Vector<u32> pixels;
    CGContextRef context { nullptr };
    int width { 0 };
    int height { 0 };
    Vector<u8> mask;
};

Scratch& scratch()
{
    static NeverDestroyed<Scratch> scratch;
    return *scratch;
}

double synthetic_bold_stroke_width(double size)
{
    static constexpr struct {
        double size;
        double share;
    } points[] = { { 9, 0.0082 }, { 12, 0.0135 }, { 16, 0.018 }, { 24, 0.022 }, { 48, 0.0236 } };
    if (size <= points[0].size)
        return size * points[0].share;
    for (size_t i = 1; i < array_size(points); ++i) {
        if (size <= points[i].size) {
            auto t = (size - points[i - 1].size) / (points[i].size - points[i - 1].size);
            return size * mix(points[i - 1].share, points[i].share, t);
        }
    }
    return size * points[array_size(points) - 1].share;
}

struct RunRaster {
    CTFontRef font { nullptr };
    // The linear part of the matrix of the run, in the y-down space of the mask: x' = a x + c y and y' = b x + d y.
    double a { 1 }, b { 0 }, c { 0 }, d { 1 };
    bool smooths { true };
    bool antialiased { true };
    bool in_color { false };
    // Glyphs of an sbix bitmap strike lie at the nearest whole pixel.
    bool at_whole_pixels { false };
    // The width of the stroke of a synthetic bold, before the matrix of the run, or 0.
    double stroke_width { 0 };
    Gfx::Color fill { Gfx::Color::Black };
    u8 const* coverage { nullptr };
};

Gfx::IntRect device_bounds(CGRect glyph_rect, RunRaster const& raster, int margin)
{
    // The font rect runs up. The corners go through the matrix of the run, with y down.
    double xs[2] = { glyph_rect.origin.x, glyph_rect.origin.x + glyph_rect.size.width };
    double ys[2] = { -(glyph_rect.origin.y + glyph_rect.size.height), -glyph_rect.origin.y };
    double left = raster.a * xs[0] + raster.c * ys[0];
    double top = raster.b * xs[0] + raster.d * ys[0];
    double right = left;
    double bottom = top;
    for (auto x : xs) {
        for (auto y : ys) {
            auto device_x = raster.a * x + raster.c * y;
            auto device_y = raster.b * x + raster.d * y;
            left = min(left, device_x);
            right = max(right, device_x);
            top = min(top, device_y);
            bottom = max(bottom, device_y);
        }
    }
    // A stroke and font smoothing reach past the outline, and a quarter of a pixel moves the glyph.
    auto grow = raster.stroke_width * max(AK::abs(raster.a) + AK::abs(raster.c), AK::abs(raster.b) + AK::abs(raster.d)) + 2;
    auto x0 = static_cast<int>(AK::floor(left - grow)) - margin;
    auto y0 = static_cast<int>(AK::floor(top - grow)) - margin;
    auto x1 = static_cast<int>(AK::ceil(right + grow)) + margin;
    auto y1 = static_cast<int>(AK::ceil(bottom + grow)) + margin;
    return { x0, y0, x1 - x0, y1 - y0 };
}

enum class Drawn : u8 {
    Mask,
    TouchesEdge,
    TooLarge,
};

CGContextRef create_context(u32* pixels, int width, int height)
{
    static auto* color_space = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    return CGBitmapContextCreate(pixels, width, height, 8, static_cast<size_t>(width) * 4, color_space, static_cast<u32>(kCGImageAlphaPremultipliedFirst) | static_cast<u32>(kCGBitmapByteOrder32Little));
}

Drawn draw_glyph(RunRaster const& raster, CGGlyph glyph, RustFFI::FfiGlyphMaskRequest request, Gfx::IntRect bounds, size_t index, void* receiver, GlyphMaskReceiver receive)
{
    auto width = bounds.width();
    auto height = bounds.height();
    if (width <= 0 || height <= 0 || width > 2 * largest_mask_side || height > 2 * largest_mask_side)
        return Drawn::TooLarge;

    // The glyph is drawn into the top left of the pixels of the context, which can be larger.
    auto& kept = scratch();
    Vector<u32> own_pixels;
    CGContextRef own_context = nullptr;
    ScopeGuard release_own_context = [&] {
        if (own_context)
            CGContextRelease(own_context);
    };
    u32* pixels = nullptr;
    CGContextRef context = nullptr;
    int stride = width;
    int context_height = height;
    if (width <= largest_kept_context_side && height <= largest_kept_context_side) {
        if (!kept.context || kept.width < width || kept.height < height) {
            if (kept.context)
                CGContextRelease(kept.context);
            kept.width = max(kept.width, width);
            kept.height = max(kept.height, height);
            kept.pixels.resize(static_cast<size_t>(kept.width) * kept.height);
            kept.context = create_context(kept.pixels.data(), kept.width, kept.height);
            if (!kept.context) {
                kept.width = 0;
                kept.height = 0;
                return Drawn::TooLarge;
            }
        }
        pixels = kept.pixels.data();
        context = kept.context;
        stride = kept.width;
        context_height = kept.height;
    } else {
        own_pixels.resize(static_cast<size_t>(width) * height);
        own_context = create_context(own_pixels.data(), width, height);
        if (!own_context)
            return Drawn::TooLarge;
        pixels = own_pixels.data();
        context = own_context;
    }
    for (int y = 0; y < height; ++y)
        __builtin_memset(&pixels[static_cast<size_t>(y) * stride], 0, static_cast<size_t>(width) * sizeof(u32));

    CGContextSaveGState(context);
    ScopeGuard restore_state = [&] { CGContextRestoreGState(context); };
    CGContextSetRGBFillColor(context, raster.fill.red() / 255.0, raster.fill.green() / 255.0, raster.fill.blue() / 255.0, 1);
    CGContextSetRGBStrokeColor(context, raster.fill.red() / 255.0, raster.fill.green() / 255.0, raster.fill.blue() / 255.0, 1);
    CGContextSetAllowsAntialiasing(context, raster.antialiased);
    CGContextSetShouldAntialias(context, raster.antialiased);
    CGContextSetAllowsFontSmoothing(context, raster.smooths);
    CGContextSetShouldSmoothFonts(context, raster.smooths);
    CGContextSetAllowsFontSubpixelPositioning(context, true);
    CGContextSetShouldSubpixelPositionFonts(context, true);
    CGContextSetAllowsFontSubpixelQuantization(context, false);
    CGContextSetShouldSubpixelQuantizeFonts(context, false);
    if (raster.stroke_width > 0) {
        CGContextSetTextDrawingMode(context, kCGTextFillStroke);
        CGContextSetLineWidth(context, raster.stroke_width);
        CGContextSetLineJoin(context, kCGLineJoinRound);
    }
    // The origin lies at pixel (-x, -y) of the bounds plus the requested quarters of a pixel. The y axis runs up from the bottom.
    auto offset_of = [&](u8 quarters) { return raster.at_whole_pixels ? (quarters >= 2 ? 1.0 : 0.0) : quarters * 0.25; };
    auto origin_x = -bounds.x() + offset_of(request.subpixel_x);
    auto origin_y = context_height + bounds.y() - offset_of(request.subpixel_y);
    CGContextConcatCTM(context, CGAffineTransformMake(raster.a, -raster.b, -raster.c, raster.d, origin_x, origin_y));
    CGPoint position = CGPointZero;
    CTFontDrawGlyphs(raster.font, &glyph, &position, 1, context);

    int left = width, top = height, right = -1, bottom = -1;
    for (int y = 0; y < height; ++y) {
        auto const* row = &pixels[static_cast<size_t>(y) * stride];
        for (int x = 0; x < width; ++x) {
            if ((row[x] >> 24) == 0)
                continue;
            left = min(left, x);
            right = max(right, x);
            top = min(top, y);
            bottom = max(bottom, y);
        }
    }
    if (right < 0) {
        receive(receiver, index, {}, {});
        return Drawn::Mask;
    }
    if (left == 0 || top == 0 || right == width - 1 || bottom == height - 1)
        return Drawn::TouchesEdge;
    auto mask_width = right - left + 1;
    auto mask_height = bottom - top + 1;
    if (mask_width > largest_mask_side || mask_height > largest_mask_side)
        return Drawn::TooLarge;

    size_t bytes_per_pixel = raster.in_color ? 4 : 1;
    auto& mask = scratch().mask;
    mask.resize(static_cast<size_t>(mask_width) * mask_height * bytes_per_pixel);
    size_t offset = 0;
    for (int y = top; y <= bottom; ++y) {
        auto const* row = &pixels[static_cast<size_t>(y) * stride];
        for (int x = left; x <= right; ++x) {
            auto pixel = row[x];
            if (raster.in_color) {
                // NB: The pixels are premultiplied BGRA in memory, as the receiver takes them.
                __builtin_memcpy(&mask[offset], &pixel, 4);
                offset += 4;
            } else {
                mask[offset++] = raster.coverage[pixel >> 24];
            }
        }
    }
    Gfx::IntRect rect { bounds.x() + left, bounds.y() + top, mask_width, mask_height };
    receive(receiver, index, rect, mask.span());
    return Drawn::Mask;
}

void make_masks(Gfx::Font const& font, RustFFI::FfiGlyphRun const& run, Gfx::Color color, ReadonlySpan<RustFFI::FfiGlyphMaskRequest> requests, bool in_color, void* receiver, GlyphMaskReceiver receive, Vector<CoreTextLeftOver>& left_over)
{
    auto leave_all = [&](CoreTextMaskFallback reason) {
        for (size_t i = 0; i < requests.size(); ++i)
            left_over.append({ i, reason });
    };
    auto synthesis = font.synthesis();
    auto size = font.pixel_size() * run.scale;
    float skew = synthesis.oblique_angle != 0 ? -AK::tan(AK::to_radians(synthesis.oblique_angle)) : 0;

    RunRaster raster;
    raster.antialiased = static_cast<Compositing::FontSmoothing>(run.font_smoothing) != Compositing::FontSmoothing::None;
    raster.smooths = raster.antialiased && core_text_smooths_glyphs(run.font_smoothing);
    raster.in_color = in_color;
    raster.a = run.matrix_scale_x;
    raster.b = run.matrix_skew_y;
    raster.c = run.matrix_skew_x;
    raster.d = run.matrix_scale_y;
    // A run of no size draws nothing. The font API takes a size of 0 as its default size.
    if (!(size > 0) || raster.a * raster.d - raster.b * raster.c == 0) {
        for (size_t i = 0; i < requests.size(); ++i)
            receive(receiver, i, {}, {});
        return;
    }
    float font_skew = skew;
    if (in_color) {
        bool upright = run.matrix_skew_x == 0 && run.matrix_skew_y == 0 && run.matrix_scale_x > 0 && run.matrix_scale_y > 0;
        if (!upright) {
            leave_all(CoreTextMaskFallback::ColorGlyphsTransformed);
            return;
        }
        // Glyphs in color take the vertical scale of the run in the size of the font, and the matrix scales them along x by what is left.
        size *= run.matrix_scale_y;
        raster.a = run.matrix_scale_x / run.matrix_scale_y;
        raster.d = 1;
        font_skew = 0;
        if (skew != 0) {
            auto length = AK::sqrt(1 + skew * skew);
            raster.a /= length;
            raster.d /= length;
            raster.c = skew * raster.a;
        }
        raster.fill = color.with_alpha(255);
    } else {
        auto lengths_of_axes = AK::sqrt(raster.c * raster.c + raster.d * raster.d);
        if (synthesis.bold)
            raster.stroke_width = synthetic_bold_stroke_width(size * lengths_of_axes) / lengths_of_axes;
        auto color_class = core_text_color_class(color, raster.smooths);
        raster.coverage = raster.smooths ? smoothed_coverage[color_class] : default_text_coverage[color_class];
    }

    auto reason = CoreTextMaskFallback::FaceNotLoaded;
    auto font_of_run = FaceCache::the().run_font(font, size, font_skew, in_color, reason);
    if (!font_of_run.has_value()) {
        leave_all(reason);
        return;
    }
    raster.font = font_of_run->font;
    raster.at_whole_pixels = in_color && font_of_run->has_bitmap_strikes;

    for (size_t i = 0; i < requests.size(); ++i) {
        CGGlyph glyph = requests[i].glyph_id;
        CGRect glyph_rect = CTFontGetBoundingRectsForGlyphs(raster.font, kCTFontOrientationHorizontal, &glyph, nullptr, 1);
        auto drawn = Drawn::TouchesEdge;
        for (int margin = 4; margin <= 256 && drawn == Drawn::TouchesEdge; margin *= 4)
            drawn = draw_glyph(raster, glyph, requests[i], device_bounds(glyph_rect, raster, margin), i, receiver, receive);
        if (drawn != Drawn::Mask)
            receive(receiver, i, { 0, 0, -1, -1 }, {});
    }
}

}

bool core_text_smooths_glyphs(u8 font_smoothing)
{
    return static_cast<Compositing::FontSmoothing>(font_smoothing) != Compositing::FontSmoothing::Antialiased;
}

unsigned core_text_color_class(Gfx::Color color, bool smooths_glyphs)
{
    if (smooths_glyphs)
        return smoothed_color_classes[color.red() >> 6][color.green() >> 6][color.blue() >> 6];
    return luminance_class_of(color);
}

void make_glyph_masks_with_core_text(Gfx::Font const& font, RustFFI::FfiGlyphRun const& run, Gfx::Color color, ReadonlySpan<RustFFI::FfiGlyphMaskRequest> requests, void* receiver, GlyphMaskReceiver receive, Vector<CoreTextLeftOver>& left_over)
{
    make_masks(font, run, color, requests, false, receiver, receive, left_over);
}

void make_color_glyph_masks_with_core_text(Gfx::Font const& font, RustFFI::FfiGlyphRun const& run, Gfx::Color color, ReadonlySpan<RustFFI::FfiGlyphMaskRequest> requests, void* receiver, GlyphMaskReceiver receive, Vector<CoreTextLeftOver>& left_over)
{
    make_masks(font, run, color, requests, true, receiver, receive, left_over);
}

}
