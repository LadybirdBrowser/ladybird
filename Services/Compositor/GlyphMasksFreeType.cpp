/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Math.h>
#include <AK/NeverDestroyed.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/ScopeGuard.h>
#include <Compositor/GlyphMasksColr.h>
#include <Compositor/GlyphMasksFreeType.h>
#include <LibGfx/AffineTransform.h>
#include <LibGfx/Font/Font.h>
#include <LibGfx/Font/Typeface.h>
#include <LibGfx/Rect.h>

#if defined(USE_FONTCONFIG)
#    include <LibGfx/Font/GlobalFontConfig.h>
#endif

#include <harfbuzz/hb.h>

#include <ft2build.h>
#include FT_FREETYPE_H
#include FT_BITMAP_H
#include FT_LCD_FILTER_H
#include FT_MULTIPLE_MASTERS_H
#include FT_OUTLINE_H
#include FT_SIZES_H

namespace Compositor {

// Dark text gets thinner and light text gets thicker, so that text keeps its weight where it is blended with its background in sRGB.
static constexpr u8 linux_coverage[8][256] = {
    { 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47, 48, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 62, 63, 64, 65, 66, 66, 67, 68, 69, 70, 71, 72, 73, 74, 75, 76, 77, 78, 79, 80, 81, 82, 83, 84, 85, 86, 87, 88, 89, 90, 91, 92, 93, 94, 95, 96, 97, 98, 98, 99, 100, 101, 102, 103, 104, 105, 106, 107, 108, 109, 110, 111, 112, 113, 114, 115, 116, 117, 118, 119, 120, 121, 121, 122, 123, 124, 125, 126, 127, 128, 129, 130, 131, 132, 133, 134, 135, 136, 137, 138, 139, 140, 141, 142, 142, 143, 144, 145, 146, 147, 148, 149, 150, 151, 152, 153, 154, 155, 156, 157, 158, 159, 160, 161, 162, 163, 163, 164, 165, 166, 167, 168, 169, 170, 171, 172, 173, 174, 175, 176, 177, 178, 179, 180, 181, 182, 183, 184, 185, 186, 187, 187, 188, 189, 190, 191, 192, 193, 194, 195, 196, 197, 198, 199, 200, 201, 202, 203, 204, 205, 206, 207, 208, 209, 210, 211, 212, 213, 214, 215, 216, 217, 218, 219, 220, 221, 222, 223, 224, 226, 227, 228, 229, 230, 231, 232, 233, 234, 235, 236, 238, 239, 240, 241, 242, 243, 245, 246, 247, 249, 250, 251, 253, 255 },
    { 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47, 48, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 62, 63, 64, 65, 66, 67, 68, 69, 70, 72, 73, 74, 75, 76, 77, 78, 79, 80, 81, 82, 83, 84, 85, 86, 87, 88, 89, 90, 91, 92, 93, 94, 95, 96, 97, 98, 99, 100, 101, 101, 102, 103, 104, 105, 106, 107, 108, 109, 110, 111, 112, 113, 114, 115, 116, 117, 118, 119, 120, 121, 122, 123, 124, 125, 126, 127, 128, 129, 130, 131, 132, 133, 134, 135, 136, 137, 138, 139, 140, 141, 142, 143, 144, 145, 146, 147, 148, 149, 150, 151, 152, 153, 154, 155, 156, 157, 158, 159, 160, 161, 162, 163, 164, 165, 166, 167, 168, 168, 169, 170, 171, 172, 173, 174, 175, 176, 177, 178, 179, 180, 181, 182, 183, 184, 185, 186, 187, 188, 189, 190, 191, 192, 193, 194, 195, 196, 197, 198, 199, 200, 201, 202, 203, 204, 205, 206, 207, 208, 209, 210, 211, 212, 213, 214, 215, 216, 217, 218, 219, 220, 221, 222, 223, 224, 225, 226, 227, 228, 229, 230, 231, 232, 233, 234, 235, 236, 237, 238, 239, 240, 241, 242, 243, 244, 245, 246, 247, 248, 249, 250, 251, 252, 253, 254, 255 },
    { 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47, 48, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 62, 63, 65, 66, 67, 68, 69, 70, 71, 72, 73, 74, 75, 76, 77, 78, 79, 80, 81, 82, 83, 84, 85, 86, 87, 88, 89, 90, 91, 92, 93, 94, 95, 96, 97, 98, 99, 100, 101, 102, 103, 104, 105, 106, 107, 108, 109, 110, 111, 112, 113, 114, 115, 116, 117, 118, 119, 120, 121, 122, 123, 124, 125, 126, 127, 128, 129, 130, 131, 132, 133, 134, 135, 136, 137, 138, 139, 140, 141, 142, 143, 144, 145, 146, 147, 148, 149, 150, 151, 152, 153, 154, 155, 156, 157, 158, 159, 160, 161, 162, 163, 164, 165, 166, 167, 168, 169, 170, 171, 172, 173, 174, 175, 176, 177, 178, 179, 180, 181, 182, 183, 184, 185, 186, 186, 187, 188, 189, 190, 191, 192, 193, 194, 195, 196, 197, 198, 199, 200, 201, 202, 203, 204, 205, 206, 207, 208, 209, 210, 211, 212, 213, 214, 215, 216, 217, 218, 218, 219, 220, 221, 222, 223, 224, 225, 226, 227, 228, 229, 230, 231, 232, 233, 234, 235, 236, 237, 238, 239, 240, 241, 242, 243, 244, 244, 245, 246, 247, 248, 249, 250, 251, 252, 253, 254, 255 },
    { 0, 1, 2, 3, 4, 5, 6, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 43, 44, 45, 46, 47, 48, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 62, 63, 64, 66, 67, 68, 69, 70, 71, 72, 73, 74, 75, 76, 77, 78, 79, 80, 81, 82, 83, 84, 85, 86, 87, 88, 89, 90, 91, 92, 93, 94, 95, 96, 97, 98, 100, 101, 102, 103, 104, 105, 106, 107, 108, 109, 110, 111, 112, 113, 114, 115, 116, 117, 118, 119, 120, 121, 122, 123, 124, 125, 126, 127, 128, 129, 130, 131, 132, 133, 134, 135, 136, 137, 138, 139, 140, 141, 142, 143, 144, 145, 146, 147, 148, 149, 150, 151, 152, 153, 154, 155, 156, 157, 158, 159, 160, 161, 162, 163, 164, 165, 166, 166, 167, 168, 169, 170, 171, 172, 173, 174, 175, 176, 177, 178, 179, 180, 181, 182, 183, 184, 185, 186, 187, 188, 189, 190, 191, 192, 193, 194, 195, 196, 197, 198, 199, 199, 200, 201, 202, 203, 204, 205, 206, 207, 208, 209, 210, 211, 212, 213, 214, 215, 216, 217, 218, 219, 219, 220, 221, 222, 223, 224, 225, 226, 227, 228, 229, 230, 231, 232, 233, 234, 235, 235, 236, 237, 238, 239, 240, 241, 242, 243, 244, 245, 246, 247, 248, 249, 249, 250, 251, 252, 253, 254, 255 },
    { 0, 1, 2, 3, 4, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 45, 46, 47, 48, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 62, 63, 64, 65, 66, 67, 68, 69, 70, 71, 72, 73, 74, 75, 76, 77, 78, 79, 80, 81, 82, 84, 85, 86, 87, 88, 89, 90, 91, 92, 93, 94, 95, 96, 97, 98, 99, 100, 101, 102, 103, 104, 105, 106, 107, 108, 109, 110, 111, 112, 113, 114, 115, 116, 117, 118, 119, 120, 121, 122, 123, 124, 125, 126, 127, 128, 129, 130, 131, 132, 133, 134, 135, 136, 137, 138, 139, 140, 141, 142, 143, 144, 145, 146, 147, 148, 149, 150, 151, 152, 153, 154, 155, 156, 157, 158, 159, 160, 161, 162, 163, 164, 165, 166, 167, 168, 169, 170, 171, 172, 173, 174, 175, 176, 177, 178, 178, 179, 180, 181, 182, 183, 184, 185, 186, 187, 188, 189, 190, 191, 192, 193, 194, 195, 196, 197, 198, 199, 200, 200, 201, 202, 203, 204, 205, 206, 207, 208, 209, 210, 211, 212, 213, 214, 215, 215, 216, 217, 218, 219, 220, 221, 222, 223, 224, 225, 226, 227, 228, 229, 229, 230, 231, 232, 233, 234, 235, 236, 237, 238, 239, 240, 240, 241, 242, 243, 244, 245, 246, 247, 248, 249, 250, 250, 251, 252, 253, 254, 255 },
    { 0, 1, 2, 3, 5, 6, 7, 8, 9, 10, 11, 13, 14, 15, 16, 17, 18, 19, 21, 22, 23, 24, 25, 26, 27, 28, 29, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 42, 43, 44, 45, 46, 47, 48, 49, 50, 51, 52, 54, 55, 56, 57, 58, 59, 60, 61, 62, 63, 64, 65, 66, 67, 69, 70, 71, 72, 73, 74, 75, 76, 77, 78, 79, 80, 81, 82, 83, 84, 85, 86, 87, 88, 89, 91, 92, 93, 94, 95, 96, 97, 98, 99, 100, 101, 102, 103, 104, 105, 106, 107, 108, 109, 110, 111, 112, 113, 114, 115, 116, 117, 118, 119, 120, 121, 122, 123, 124, 125, 126, 127, 128, 129, 130, 131, 132, 133, 134, 135, 136, 137, 138, 139, 140, 141, 142, 143, 144, 145, 146, 147, 148, 149, 150, 151, 152, 153, 154, 155, 156, 157, 158, 159, 160, 161, 161, 162, 163, 164, 165, 166, 167, 168, 169, 170, 171, 172, 173, 174, 175, 176, 177, 178, 179, 180, 181, 182, 183, 183, 184, 185, 186, 187, 188, 189, 190, 191, 192, 193, 194, 195, 196, 197, 198, 199, 199, 200, 201, 202, 203, 204, 205, 206, 207, 208, 209, 210, 211, 212, 212, 213, 214, 215, 216, 217, 218, 219, 220, 221, 222, 223, 223, 224, 225, 226, 227, 228, 229, 230, 231, 232, 233, 233, 234, 235, 236, 237, 238, 239, 240, 241, 242, 242, 243, 244, 245, 246, 247, 248, 249, 250, 251, 251, 252, 253, 254, 255 },
    { 0, 1, 3, 4, 5, 6, 8, 9, 10, 11, 12, 14, 15, 16, 17, 18, 20, 21, 22, 23, 24, 26, 27, 28, 29, 30, 31, 33, 34, 35, 36, 37, 38, 39, 41, 42, 43, 44, 45, 46, 47, 48, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 61, 62, 63, 64, 65, 66, 67, 68, 69, 70, 71, 72, 73, 75, 76, 77, 78, 79, 80, 81, 82, 83, 84, 85, 86, 87, 88, 89, 90, 91, 92, 93, 94, 95, 96, 97, 99, 100, 101, 102, 103, 104, 105, 106, 107, 108, 109, 110, 111, 112, 113, 114, 115, 116, 117, 118, 119, 120, 121, 122, 123, 124, 125, 126, 127, 128, 129, 130, 131, 132, 133, 134, 135, 135, 136, 137, 138, 139, 140, 141, 142, 143, 144, 145, 146, 147, 148, 149, 150, 151, 152, 153, 154, 155, 156, 157, 158, 159, 160, 161, 161, 162, 163, 164, 165, 166, 167, 168, 169, 170, 171, 172, 173, 174, 175, 176, 177, 177, 178, 179, 180, 181, 182, 183, 184, 185, 186, 187, 188, 189, 190, 190, 191, 192, 193, 194, 195, 196, 197, 198, 199, 200, 201, 201, 202, 203, 204, 205, 206, 207, 208, 209, 210, 211, 211, 212, 213, 214, 215, 216, 217, 218, 219, 220, 220, 221, 222, 223, 224, 225, 226, 227, 228, 229, 229, 230, 231, 232, 233, 234, 235, 236, 237, 237, 238, 239, 240, 241, 242, 243, 244, 244, 245, 246, 247, 248, 249, 250, 251, 252, 252, 253, 254, 255 },
    { 0, 2, 4, 6, 8, 9, 11, 12, 14, 15, 17, 18, 19, 21, 22, 23, 25, 26, 27, 29, 30, 31, 32, 34, 35, 36, 37, 38, 40, 41, 42, 43, 44, 46, 47, 48, 49, 50, 51, 52, 54, 55, 56, 57, 58, 59, 60, 61, 62, 64, 65, 66, 67, 68, 69, 70, 71, 72, 73, 74, 75, 76, 78, 79, 80, 81, 82, 83, 84, 85, 86, 87, 88, 89, 90, 91, 92, 93, 94, 95, 96, 97, 98, 99, 100, 101, 102, 103, 104, 105, 106, 107, 108, 109, 110, 111, 112, 113, 114, 115, 116, 117, 118, 119, 120, 121, 122, 123, 124, 125, 126, 127, 128, 128, 129, 130, 131, 132, 133, 134, 135, 136, 137, 138, 139, 140, 141, 142, 143, 144, 145, 146, 146, 147, 148, 149, 150, 151, 152, 153, 154, 155, 156, 157, 158, 159, 159, 160, 161, 162, 163, 164, 165, 166, 167, 168, 169, 169, 170, 171, 172, 173, 174, 175, 176, 177, 178, 179, 179, 180, 181, 182, 183, 184, 185, 186, 187, 188, 188, 189, 190, 191, 192, 193, 194, 195, 196, 196, 197, 198, 199, 200, 201, 202, 203, 203, 204, 205, 206, 207, 208, 209, 210, 210, 211, 212, 213, 214, 215, 216, 217, 217, 218, 219, 220, 221, 222, 223, 223, 224, 225, 226, 227, 228, 229, 229, 230, 231, 232, 233, 234, 235, 235, 236, 237, 238, 239, 240, 241, 241, 242, 243, 244, 245, 246, 247, 247, 248, 249, 250, 251, 252, 252, 253, 254, 255 },
};

ReadonlyBytes freetype_text_coverage(bool for_tests, unsigned color_class)
{
    auto const& tables = for_tests ? default_text_coverage : linux_coverage;
    return { tables[color_class], 256 };
}

static constexpr size_t most_faces = 32;
static constexpr size_t most_sizes_per_face = 8;

namespace {

struct CachedSize {
    FT_F26Dot6 width { 0 };
    FT_F26Dot6 height { 0 };
    FT_Size size { nullptr };
    u64 last_use { 0 };
};

// The face holds the data, so the entry keeps it alive.
struct CachedFace {
    AK_MAKE_NONCOPYABLE(CachedFace);
    AK_MAKE_NONMOVABLE(CachedFace);
    AK_ALLOC_WITH_KMALLOC;

public:
    CachedFace() = default;
    ~CachedFace()
    {
        // NB: This also frees the sizes of the face.
        if (face)
            FT_Done_Face(face);
    }

    RefPtr<Gfx::Typeface::FontDataBacking> backing;
    u32 collection_index { 0 };
    Vector<Gfx::FontVariationAxis> axes;
    FT_Face face { nullptr };
    Optional<FreeTypeMaskFallback> failure;
    Vector<CachedSize, most_sizes_per_face> sizes;
    FT_Size strike_size { nullptr };
    u64 last_use { 0 };
};

class FaceCache {
public:
    static FaceCache& the()
    {
        static NeverDestroyed<FaceCache> cache;
        return *cache;
    }

    FT_Library library() const { return m_library; }

    FT_Face face(Gfx::Font const& font, FreeTypeMaskFallback& reason)
    {
        auto* found = face_of(font, reason);
        return found ? found->face : nullptr;
    }

    // Activates the smallest strike at least as large as the requested size, else the largest. Null with the reason where there is none.
    FT_Face face_at_strike(Gfx::Font const& font, double size, FT_Bitmap_Size& strike, FreeTypeMaskFallback& reason)
    {
        auto* found = face_of(font, reason);
        if (!found)
            return nullptr;
        auto& entry = *found;
        auto* face = entry.face;
        if (face->num_fixed_sizes <= 0) {
            reason = FreeTypeMaskFallback::GlyphNotLoaded;
            return nullptr;
        }
        int best = 0;
        for (int i = 1; i < face->num_fixed_sizes; ++i) {
            auto ppem = face->available_sizes[i].y_ppem / 64.0;
            auto best_ppem = face->available_sizes[best].y_ppem / 64.0;
            if (best_ppem < size ? ppem > best_ppem : ppem >= size && ppem < best_ppem)
                best = i;
        }
        if (!entry.strike_size && FT_New_Size(face, &entry.strike_size) != 0) {
            entry.strike_size = nullptr;
            reason = FreeTypeMaskFallback::FaceNotLoaded;
            return nullptr;
        }
        FT_Activate_Size(entry.strike_size);
        if (FT_Select_Size(face, best) != 0) {
            reason = FreeTypeMaskFallback::FaceNotLoaded;
            return nullptr;
        }
        strike = face->available_sizes[best];
        return face;
    }

    FT_Face face_at_size(Gfx::Font const& font, FT_F26Dot6 width, FT_F26Dot6 height, FreeTypeMaskFallback& reason)
    {
        auto* found = face_of(font, reason);
        if (!found)
            return nullptr;
        auto& entry = *found;
        for (auto& size : entry.sizes) {
            if (size.width == width && size.height == height) {
                size.last_use = m_clock;
                FT_Activate_Size(size.size);
                return entry.face;
            }
        }
        CachedSize* size = nullptr;
        if (entry.sizes.size() < most_sizes_per_face) {
            FT_Size new_size = nullptr;
            if (FT_New_Size(entry.face, &new_size) != 0) {
                reason = FreeTypeMaskFallback::FaceNotLoaded;
                return nullptr;
            }
            entry.sizes.append({ .size = new_size });
            size = &entry.sizes.last();
        } else {
            size = &entry.sizes[0];
            for (auto& candidate : entry.sizes) {
                if (candidate.last_use < size->last_use)
                    size = &candidate;
            }
        }
        FT_Activate_Size(size->size);
        if (FT_Set_Char_Size(entry.face, width, height, 72, 72) != 0) {
            size->width = 0;
            size->height = 0;
            reason = FreeTypeMaskFallback::FaceNotLoaded;
            return nullptr;
        }
        size->width = width;
        size->height = height;
        size->last_use = m_clock;
        return entry.face;
    }

private:
    friend class AK::NeverDestroyed<FaceCache>;

    FaceCache()
    {
        if (FT_Init_FreeType(&m_library) != 0)
            m_library = nullptr;
    }

    CachedFace* face_of(Gfx::Font const& font, FreeTypeMaskFallback& reason)
    {
        auto const& typeface = font.typeface();
        auto backing = typeface.font_data_backing();
        if (!backing) {
            reason = FreeTypeMaskFallback::NoFontData;
            return nullptr;
        }
        auto axes = font.variation_settings().to_sorted_list();
        for (auto& entry : m_faces) {
            if (entry->backing.ptr() != backing.ptr() || entry->collection_index != typeface.collection_index() || entry->axes != axes)
                continue;
            if (entry->failure.has_value()) {
                reason = *entry->failure;
                return nullptr;
            }
            entry->last_use = ++m_clock;
            return entry.ptr();
        }

        auto entry = make<CachedFace>();
        entry->backing = backing;
        entry->collection_index = typeface.collection_index();
        entry->axes = move(axes);
        entry->failure = open_face(*entry);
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
        added.last_use = ++m_clock;
        return &added;
    }

    Optional<FreeTypeMaskFallback> open_face(CachedFace& entry)
    {
        if (!m_library)
            return FreeTypeMaskFallback::FaceNotLoaded;
        auto bytes = entry.backing->bytes();
        if (FT_New_Memory_Face(m_library, bytes.data(), static_cast<FT_Long>(bytes.size()), static_cast<FT_Long>(entry.collection_index), &entry.face) != 0) {
            entry.face = nullptr;
            return FreeTypeMaskFallback::FaceNotLoaded;
        }
        if (entry.axes.is_empty() || !FT_HAS_MULTIPLE_MASTERS(entry.face))
            return {};

        FT_MM_Var* variations = nullptr;
        if (FT_Get_MM_Var(entry.face, &variations) != 0)
            return FreeTypeMaskFallback::FaceNotLoaded;
        Vector<FT_Fixed> coordinates;
        coordinates.resize(variations->num_axis);
        if (FT_Get_Var_Design_Coordinates(entry.face, variations->num_axis, coordinates.data()) != 0) {
            for (FT_UInt i = 0; i < variations->num_axis; ++i)
                coordinates[i] = variations->axis[i].def;
        }
        for (FT_UInt i = 0; i < variations->num_axis; ++i) {
            auto const& axis = variations->axis[i];
            for (auto const& asked : entry.axes) {
                if (asked.tag.to_u32() != axis.tag)
                    continue;
                auto value = static_cast<FT_Fixed>(AK::round(static_cast<double>(asked.value) * 65536.0));
                coordinates[i] = clamp(value, axis.minimum, axis.maximum);
            }
        }
        auto error = FT_Set_Var_Design_Coordinates(entry.face, variations->num_axis, coordinates.data());
        FT_Done_MM_Var(m_library, variations);
        if (error != 0)
            return FreeTypeMaskFallback::FaceNotLoaded;
        return {};
    }

    FT_Library m_library { nullptr };
    Vector<NonnullOwnPtr<CachedFace>> m_faces;
    u64 m_clock { 0 };
};

struct RunRaster {
    FT_F26Dot6 width { 0 };
    FT_F26Dot6 height { 0 };
    FT_Int32 load_flags { 0 };
    FT_Matrix matrix {};
    bool transforms { false };
    // The strength of a synthetic bold, in 26.6 pixels, or 0.
    FT_Pos embolden { 0 };
    u8 const* coverage { nullptr };
    u8 part_coverage[3][256] {};
};

// The renderer multiplies the coverage by the alpha again, so the mask holds the coverage divided by it.
void fill_lcd_part_coverage(u8 (&part)[256], u8 const* coverage, u8 alpha)
{
    for (size_t raw = 0; raw < 256; ++raw) {
        unsigned steps = coverage[raw] >> 3;
        steps += steps >> 4;
        steps = (steps * (alpha + 1u)) >> 8;
        part[raw] = alpha == 0 ? 0 : static_cast<u8>(min(255u, (steps * 255u * 255u + 16u * alpha) / (32u * alpha)));
    }
}

// The fraction of the skew is cut off toward zero. Rounding would change the glyph coverage.
FT_Fixed to_fixed(double value)
{
    return static_cast<FT_Fixed>(value * 65536.0);
}

double synthetic_bold_strength(double size)
{
    auto share = size < 9
        ? mix(1.0 / 32, 1.0 / 24, clamp((size - 5) / 4, 0.0, 1.0))
        : mix(1.0 / 24, 1.0 / 32, clamp((size - 9) / 27, 0.0, 1.0));
    return size * share;
}

Optional<RunRaster> run_raster(Gfx::Font const& font, RustFFI::FfiGlyphRun const& run, FreeTypeMaskSettings settings, Gfx::Color color)
{
    auto size = static_cast<double>(font.pixel_size() * run.scale);
    auto synthesis = font.synthesis();
    // The y axis runs down, so a slant that tips the tops of the glyphs toward the end of the line is a negative skew.
    double skew = synthesis.oblique_angle != 0 ? -AK::tan(AK::to_radians(synthesis.oblique_angle)) : 0;

    double a = run.matrix_scale_x;
    double b = run.matrix_skew_y;
    double c = run.matrix_skew_x;
    double d = run.matrix_scale_y;
    double l00 = a;
    double l01 = a * skew + c;
    double l10 = b;
    double l11 = b * skew + d;

    // The rasterizer scales and hints the glyph at the lengths of its axes. The rest of the matrix moves the hinted outline.
    auto x_scale = AK::sqrt(a * a + b * b);
    auto y_scale = AK::sqrt(c * c + d * d);
    if (!(x_scale > 0) || !(y_scale > 0))
        return {};
    RunRaster raster;
    raster.width = static_cast<FT_F26Dot6>(AK::round(size * x_scale * 64));
    raster.height = static_cast<FT_F26Dot6>(AK::round(size * y_scale * 64));
    if (raster.width <= 0 || raster.height <= 0)
        return {};
    // The rasterizer's y axis runs up.
    raster.matrix = {
        .xx = to_fixed(l00 / x_scale),
        .xy = to_fixed(-l01 / y_scale),
        .yx = to_fixed(-l10 / x_scale),
        .yy = to_fixed(l11 / y_scale),
    };
    raster.transforms = raster.matrix.xx != 0x10000 || raster.matrix.xy != 0 || raster.matrix.yx != 0 || raster.matrix.yy != 0x10000;

    // Hinting only applies where the axes of the glyph stay on the axes of the device.
    bool keeps_axes = (l01 == 0 && l10 == 0) || (l00 == 0 && l11 == 0);
    raster.load_flags = FT_LOAD_NO_BITMAP;
#ifdef FT_LOAD_NO_SVG
    raster.load_flags |= FT_LOAD_NO_SVG;
#endif
    if (!keeps_axes || settings.hinting_style == Gfx::FontHintingStyle::None) {
        raster.load_flags |= FT_LOAD_NO_HINTING;
    } else {
        raster.load_flags |= settings.hinting_style == Gfx::FontHintingStyle::Slight ? FT_LOAD_TARGET_LIGHT : FT_LOAD_TARGET_NORMAL;
        if (settings.force_autohinting)
            raster.load_flags |= FT_LOAD_FORCE_AUTOHINT;
    }

    if (synthesis.bold)
        raster.embolden = static_cast<FT_Pos>(AK::round(synthetic_bold_strength(size * y_scale) * 64));
    auto table = [&](unsigned color_class) { return freetype_text_coverage(settings.for_tests, color_class).data(); };
    raster.coverage = table(luminance_class_of(color));
    fill_lcd_part_coverage(raster.part_coverage[0], table(color.red() >> 5), color.alpha());
    fill_lcd_part_coverage(raster.part_coverage[1], table(color.green() >> 5), color.alpha());
    fill_lcd_part_coverage(raster.part_coverage[2], table(color.blue() >> 5), color.alpha());
    return raster;
}

Vector<u8>& mask_scratch()
{
    static NeverDestroyed<Vector<u8>> scratch;
    return *scratch;
}

enum class Channels : u8 {
    One,
    Horizontal,
    Vertical,
};

enum class Rendered : u8 {
    Yes,
    No,
    TooLarge,
};

Rendered render_glyph(FT_Face face, RunRaster const& raster, RustFFI::FfiGlyphMaskRequest request, Channels channels)
{
    if (FT_Load_Glyph(face, request.glyph_id, raster.load_flags) != 0)
        return Rendered::No;
    auto* slot = face->glyph;
    if (slot->format != FT_GLYPH_FORMAT_OUTLINE)
        return Rendered::No;
    auto* outline = &slot->outline;
    if (raster.embolden != 0) {
        // The outline grows to the right and up, so moving it back by half of the growth makes it grow on all sides.
        FT_Outline_EmboldenXY(outline, raster.embolden, raster.embolden);
        FT_Outline_Translate(outline, -raster.embolden / 2, -raster.embolden / 2);
    }
    if (raster.transforms)
        FT_Outline_Transform(outline, &raster.matrix);
    FT_Outline_Translate(outline, request.subpixel_x * 16, -request.subpixel_y * 16);
    // Clearing the overlap flag avoids rasterizing at four times the resolution on each axis.
#ifdef FT_OUTLINE_OVERLAP
    outline->flags &= ~FT_OUTLINE_OVERLAP;
#endif
    // The rasterizer can render an outline of any size, so the pixels of its box are counted first.
    FT_BBox box;
    FT_Outline_Get_CBox(outline, &box);
    if (((box.xMax + 63) >> 6) - (box.xMin >> 6) > largest_mask_side || ((box.yMax + 63) >> 6) - (box.yMin >> 6) > largest_mask_side)
        return Rendered::TooLarge;
    auto mode = FT_RENDER_MODE_NORMAL;
    if (channels == Channels::Horizontal)
        mode = FT_RENDER_MODE_LCD;
    else if (channels == Channels::Vertical)
        mode = FT_RENDER_MODE_LCD_V;
    return FT_Render_Glyph(slot, mode) == 0 ? Rendered::Yes : Rendered::No;
}

// With LCD channels, the parts are in the order of the bitmap, and `swaps_parts` reverses them.
void receive_rendered_glyph(FT_GlyphSlot slot, RunRaster const& raster, Channels channels, bool swaps_parts, size_t index, void* receiver, GlyphMaskReceiver receive)
{
    auto const& bitmap = slot->bitmap;
    unsigned columns_per_pixel = channels == Channels::Horizontal ? 3 : 1;
    unsigned rows_per_pixel = channels == Channels::Vertical ? 3 : 1;
    unsigned width = bitmap.width / columns_per_pixel;
    unsigned height = bitmap.rows / rows_per_pixel;
    unsigned parts = channels == Channels::One ? 1 : 3;
    auto part_at = [&](unsigned x, unsigned y, unsigned part) -> u8 {
        auto column = x * columns_per_pixel + (channels == Channels::Horizontal ? part : 0);
        auto row = y * rows_per_pixel + (channels == Channels::Vertical ? part : 0);
        return bitmap.buffer[static_cast<ptrdiff_t>(row) * bitmap.pitch + column];
    };

    unsigned left = width, top = height, right = 0, bottom = 0;
    for (unsigned y = 0; y < height; ++y) {
        for (unsigned x = 0; x < width; ++x) {
            bool covered = false;
            for (unsigned part = 0; part < parts && !covered; ++part)
                covered = part_at(x, y, part) != 0;
            if (!covered)
                continue;
            left = min(left, x);
            top = min(top, y);
            right = max(right, x + 1);
            bottom = max(bottom, y + 1);
        }
    }
    if (right <= left || bottom <= top) {
        receive(receiver, index, {}, {});
        return;
    }
    auto mask_width = right - left;
    auto mask_height = bottom - top;
    if (mask_width > largest_mask_side || mask_height > largest_mask_side) {
        receive(receiver, index, { 0, 0, -1, -1 }, {});
        return;
    }

    auto& mask = mask_scratch();
    mask.resize(static_cast<size_t>(mask_width) * mask_height * parts);
    size_t offset = 0;
    for (unsigned y = top; y < bottom; ++y) {
        for (unsigned x = left; x < right; ++x) {
            for (unsigned part = 0; part < parts; ++part) {
                auto const* coverage = parts == 1 ? raster.coverage : raster.part_coverage[part];
                mask[offset++] = coverage[part_at(x, y, swaps_parts ? parts - 1 - part : part)];
            }
        }
    }
    Gfx::IntRect rect { slot->bitmap_left + static_cast<int>(left), -slot->bitmap_top + static_cast<int>(top), static_cast<int>(mask_width), static_cast<int>(mask_height) };
    receive(receiver, index, rect, mask.span());
}

Gfx::IntRect covered_part(ReadonlyBytes pixels, Gfx::IntSize size, size_t bytes_per_pixel)
{
    int left = size.width(), top = size.height(), right = 0, bottom = 0;
    for (int y = 0; y < size.height(); ++y) {
        for (int x = 0; x < size.width(); ++x) {
            if (pixels[(static_cast<size_t>(y) * size.width() + x + 1) * bytes_per_pixel - 1] == 0)
                continue;
            left = min(left, x);
            top = min(top, y);
            right = max(right, x + 1);
            bottom = max(bottom, y + 1);
        }
    }
    if (right <= left)
        return {};
    return { left, top, right - left, bottom - top };
}

// The mask spans the rect around the origin of the glyph, or none where its width is negative.
void receive_covered_part(ReadonlyBytes pixels, Gfx::IntRect rect, size_t bytes_per_pixel, u8 const* coverage, size_t index, void* receiver, GlyphMaskReceiver receive)
{
    auto covered = rect.width() < 0 ? Gfx::IntRect {} : covered_part(pixels, rect.size(), bytes_per_pixel);
    if (rect.width() < 0 || covered.width() > largest_mask_side || covered.height() > largest_mask_side) {
        receive(receiver, index, { 0, 0, -1, -1 }, {});
        return;
    }
    if (covered.is_empty()) {
        receive(receiver, index, {}, {});
        return;
    }
    auto& mask = mask_scratch();
    mask.resize(static_cast<size_t>(covered.width()) * covered.height() * bytes_per_pixel);
    size_t offset = 0;
    for (int y = covered.top(); y < covered.bottom(); ++y) {
        auto const* row = &pixels[(static_cast<size_t>(y) * rect.width() + covered.left()) * bytes_per_pixel];
        for (size_t i = 0; i < covered.width() * bytes_per_pixel; ++i)
            mask[offset++] = coverage ? coverage[row[i]] : row[i];
    }
    receive(receiver, index, covered.translated(rect.location()), mask.span());
}

Vector<u8>& pixel_scratch()
{
    static NeverDestroyed<Vector<u8>> scratch;
    return *scratch;
}

// The matrix maps bitmap pixels to mask pixels, y down. Four-byte inputs are premultiplied. Returns a rect of negative
// width if the mask is too large.
Gfx::IntRect resample_bitmap(FT_Bitmap const& bitmap, size_t bytes_per_pixel, Gfx::AffineTransform matrix, Vector<u8>& pixels)
{
    auto width = static_cast<int>(bitmap.width);
    auto height = static_cast<int>(bitmap.rows);
    auto pitch = static_cast<ptrdiff_t>(bitmap.pitch);
    u8 const* data = bitmap.buffer;
    auto inverse = matrix.inverse();
    if (width == 0 || height == 0 || !inverse.has_value())
        return {};
    auto steps = max(AK::sqrt(inverse->a() * inverse->a() + inverse->b() * inverse->b()), AK::sqrt(inverse->c() * inverse->c() + inverse->d() * inverse->d()));
    static NeverDestroyed<Array<Vector<u8>, 2>> halves;
    for (size_t level = 0; steps > 2 && width > 1 && height > 1; ++level) {
        auto& half = (*halves)[level % 2];
        auto half_width = (width + 1) / 2;
        auto half_height = (height + 1) / 2;
        half.resize(static_cast<size_t>(half_width) * half_height * bytes_per_pixel);
        for (int y = 0; y < half_height; ++y) {
            for (int x = 0; x < half_width; ++x) {
                for (size_t byte = 0; byte < bytes_per_pixel; ++byte) {
                    unsigned sum = 2;
                    for (int j = 2 * y; j < min(2 * y + 2, height); ++j) {
                        for (int i = 2 * x; i < min(2 * x + 2, width); ++i)
                            sum += data[j * pitch + i * bytes_per_pixel + byte];
                    }
                    half[(static_cast<size_t>(y) * half_width + x) * bytes_per_pixel + byte] = static_cast<u8>(sum / 4);
                }
            }
        }
        data = half.data();
        width = half_width;
        height = half_height;
        pitch = static_cast<ptrdiff_t>(half_width * bytes_per_pixel);
        matrix.multiply({ 2, 0, 0, 2, 0, 0 });
        steps /= 2;
    }
    inverse = matrix.inverse();
    // NB: Bilinear samples reach half a pixel of the bitmap beyond its edges.
    auto rect = Gfx::enclosing_int_rect(matrix.map(Gfx::FloatRect { -0.5f, -0.5f, width + 1.0f, height + 1.0f }));
    if (rect.width() > largest_mask_side || rect.height() > largest_mask_side)
        return { 0, 0, -1, -1 };
    auto samples = clamp(static_cast<int>(AK::ceil(steps)), 1, 2);
    pixels.clear_with_capacity();
    pixels.resize_and_keep_capacity(static_cast<size_t>(rect.width()) * rect.height() * bytes_per_pixel);
    auto add_texel = [&](float* sums, int x, int y, float weight) {
        if (x < 0 || y < 0 || x >= width || y >= height)
            return;
        auto const* texel = &data[y * pitch + x * bytes_per_pixel];
        for (size_t byte = 0; byte < bytes_per_pixel; ++byte)
            sums[byte] += texel[byte] * weight;
    };
    auto weight = 1.0f / static_cast<float>(samples * samples);
    for (int y = 0; y < rect.height(); ++y) {
        for (int x = 0; x < rect.width(); ++x) {
            float sums[4] {};
            for (int sample_y = 0; sample_y < samples; ++sample_y) {
                for (int sample_x = 0; sample_x < samples; ++sample_x) {
                    float u = 0;
                    float v = 0;
                    inverse->map(rect.x() + x + (sample_x + 0.5f) / samples, rect.y() + y + (sample_y + 0.5f) / samples, u, v);
                    // NB: The centers of the pixels of the bitmap lie at halves.
                    auto left = AK::floor(u - 0.5f);
                    auto top = AK::floor(v - 0.5f);
                    auto fraction_x = u - 0.5f - left;
                    auto fraction_y = v - 0.5f - top;
                    auto i = static_cast<int>(left);
                    auto j = static_cast<int>(top);
                    add_texel(sums, i, j, (1 - fraction_x) * (1 - fraction_y));
                    add_texel(sums, i + 1, j, fraction_x * (1 - fraction_y));
                    add_texel(sums, i, j + 1, (1 - fraction_x) * fraction_y);
                    add_texel(sums, i + 1, j + 1, fraction_x * fraction_y);
                }
            }
            for (size_t byte = 0; byte < bytes_per_pixel; ++byte)
                pixels[(static_cast<size_t>(y) * rect.width() + x) * bytes_per_pixel + byte] = static_cast<u8>(min(255.0f, sums[byte] * weight + 0.5f));
        }
    }
    return rect;
}

float synthetic_skew(Gfx::Font const& font)
{
    auto angle = font.synthesis().oblique_angle;
    return angle != 0 ? -AK::tan(AK::to_radians(angle)) : 0;
}

bool make_bitmap_mask(FT_Face face, FT_Bitmap_Size const& strike, Gfx::Font const& font, RustFFI::FfiGlyphRun const& run, RustFFI::FfiGlyphMaskRequest request, Gfx::Color color, bool in_color, u8 const* coverage, size_t index, void* receiver, GlyphMaskReceiver receive)
{
    if (FT_Load_Glyph(face, request.glyph_id, in_color ? FT_LOAD_COLOR : FT_LOAD_DEFAULT) != 0 || face->glyph->format != FT_GLYPH_FORMAT_BITMAP)
        return false;
    auto* slot = face->glyph;
    // The bitmap is scaled from the strike, skewed and mapped by the run matrix about the requested quarter-pixel origin.
    auto size = font.pixel_size() * run.scale;
    Gfx::AffineTransform matrix { run.matrix_scale_x, run.matrix_skew_y, run.matrix_skew_x, run.matrix_scale_y, request.subpixel_x * 0.25f, request.subpixel_y * 0.25f };
    matrix.multiply({ 1, 0, synthetic_skew(font), 1, 0, 0 });
    matrix.multiply({ size * 64 / strike.x_ppem, 0, 0, size * 64 / strike.y_ppem, 0, 0 });
    matrix.multiply({ 1, 0, 0, 1, static_cast<float>(slot->bitmap_left), static_cast<float>(-slot->bitmap_top) });
    auto& pixels = pixel_scratch();
    if (slot->bitmap.pixel_mode == FT_PIXEL_MODE_BGRA) {
        if (!in_color)
            return false;
        // The resampling resizes the pixels, so it comes before a view of them is taken.
        auto rect = resample_bitmap(slot->bitmap, 4, matrix, pixels);
        receive_covered_part(pixels, rect, 4, nullptr, index, receiver, receive);
        return true;
    }

    auto* library = FaceCache::the().library();
    FT_Bitmap gray;
    FT_Bitmap_Init(&gray);
    ScopeGuard free_gray = [&] { FT_Bitmap_Done(library, &gray); };
    if (FT_Bitmap_Convert(library, &slot->bitmap, &gray, 1) != 0)
        return false;
    if (gray.num_grays > 1 && gray.num_grays < 256) {
        for (size_t i = 0; i < static_cast<size_t>(gray.pitch) * gray.rows; ++i)
            gray.buffer[i] = gray.buffer[i] * 255 / (gray.num_grays - 1);
        gray.num_grays = 256;
    }
    // A synthetic bold grows the glyph by a pixel of the strike along x.
    if (!in_color && font.synthesis().bold)
        (void)FT_Bitmap_Embolden(library, &gray, 64, 0);
    auto rect = resample_bitmap(gray, 1, matrix, pixels);
    if (!in_color) {
        receive_covered_part(pixels, rect, 1, coverage, index, receiver, receive);
        return true;
    }
    static NeverDestroyed<Vector<u8>> tinted;
    tinted->resize(pixels.size() * 4);
    for (size_t i = 0; i < pixels.size(); ++i) {
        auto alpha = pixels[i];
        u8 const tinted_pixel[] = { static_cast<u8>(color.blue() * alpha / 255), static_cast<u8>(color.green() * alpha / 255), static_cast<u8>(color.red() * alpha / 255), alpha };
        __builtin_memcpy(&tinted->at(i * 4), tinted_pixel, 4);
    }
    receive_covered_part(*tinted, rect, 4, nullptr, index, receiver, receive);
    return true;
}

void make_painted_mask(hb_font_t* hb_font, Gfx::FontPalette const& palette, u32 glyph_id, Gfx::AffineTransform const& font_matrix, Gfx::Color color, size_t index, void* receiver, GlyphMaskReceiver receive)
{
    hb_glyph_extents_t extents {};
    if (!hb_font_get_glyph_extents(hb_font, glyph_id, &extents)) {
        receive(receiver, index, { 0, 0, -1, -1 }, {});
        return;
    }
    if (extents.width == 0 || extents.height == 0) {
        receive(receiver, index, {}, {});
        return;
    }
    // NB: The extents run up from the top of the glyph.
    Gfx::FloatRect extents_rect { static_cast<float>(extents.x_bearing), static_cast<float>(extents.y_bearing + extents.height), static_cast<float>(extents.width), static_cast<float>(-extents.height) };
    auto bounds = Gfx::enclosing_int_rect(font_matrix.map(extents_rect));
    auto& pixels = pixel_scratch();
    for (int margin = 2;; margin *= 4) {
        auto canvas = bounds.inflated(2 * margin, 2 * margin);
        if (canvas.width() > largest_mask_side + 2 * margin || canvas.height() > largest_mask_side + 2 * margin) {
            receive(receiver, index, { 0, 0, -1, -1 }, {});
            return;
        }
        Gfx::AffineTransform matrix { font_matrix.a(), font_matrix.b(), font_matrix.c(), font_matrix.d(), font_matrix.e() - canvas.x(), font_matrix.f() - canvas.y() };
        if (!paint_color_glyph(FaceCache::the().library(), hb_font, palette, glyph_id, matrix, color, canvas.size(), pixels)) {
            receive(receiver, index, { 0, 0, -1, -1 }, {});
            return;
        }
        auto covered = covered_part(pixels, canvas.size(), 4);
        bool touches_edge = !covered.is_empty() && (covered.left() == 0 || covered.top() == 0 || covered.right() == canvas.width() || covered.bottom() == canvas.height());
        if (!touches_edge || margin >= 32) {
            receive_covered_part(pixels, canvas, 4, nullptr, index, receiver, receive);
            return;
        }
    }
}

bool make_masks(Gfx::Font const& font, RustFFI::FfiGlyphRun const& run, FreeTypeMaskSettings settings, Gfx::Color color, ReadonlySpan<RustFFI::FfiGlyphMaskRequest> requests, Channels channels, bool swaps_parts, void* receiver, GlyphMaskReceiver receive, Vector<FreeTypeLeftOver>& left_over)
{
    auto leave_all = [&](FreeTypeMaskFallback reason) {
        for (size_t i = 0; i < requests.size(); ++i)
            left_over.append({ i, reason });
    };
    auto raster = run_raster(font, run, settings, color);
    if (!raster.has_value()) {
        for (size_t i = 0; i < requests.size(); ++i)
            receive(receiver, i, {}, {});
        return false;
    }
    if (channels != Channels::One)
        raster->embolden = static_cast<FT_Pos>(AK::round(static_cast<double>(raster->embolden) * 1.1));
    auto reason = FreeTypeMaskFallback::FaceNotLoaded;
    auto* face = FaceCache::the().face(font, reason);
    if (face && !FT_IS_SCALABLE(face)) {
        FT_Bitmap_Size strike {};
        face = FaceCache::the().face_at_strike(font, max(raster->width, raster->height) / 64.0, strike, reason);
        if (!face) {
            leave_all(reason);
            return true;
        }
        for (size_t i = 0; i < requests.size(); ++i) {
            if (!make_bitmap_mask(face, strike, font, run, requests[i], color, false, raster->coverage, i, receiver, receive))
                left_over.append({ i, FreeTypeMaskFallback::GlyphNotLoaded });
        }
        return true;
    }
    face = FaceCache::the().face_at_size(font, raster->width, raster->height, reason);
    if (!face) {
        leave_all(reason);
        return false;
    }
    for (size_t i = 0; i < requests.size(); ++i) {
        switch (render_glyph(face, *raster, requests[i], channels)) {
        case Rendered::Yes:
            receive_rendered_glyph(face->glyph, *raster, channels, swaps_parts, i, receiver, receive);
            break;
        case Rendered::No:
            left_over.append({ i, FreeTypeMaskFallback::GlyphNotLoaded });
            break;
        case Rendered::TooLarge:
            receive(receiver, i, { 0, 0, -1, -1 }, {});
            break;
        }
    }
    return false;
}

#if defined(USE_FONTCONFIG)
FT_LcdFilter to_freetype_lcd_filter(Gfx::FontLcdFilter filter)
{
    switch (filter) {
    case Gfx::FontLcdFilter::None:
        return FT_LCD_FILTER_NONE;
    case Gfx::FontLcdFilter::Default:
        return FT_LCD_FILTER_DEFAULT;
    case Gfx::FontLcdFilter::Light:
        return FT_LCD_FILTER_LIGHT;
    case Gfx::FontLcdFilter::Legacy:
        return FT_LCD_FILTER_LEGACY;
    }
    VERIFY_NOT_REACHED();
}
#endif

}

bool make_glyph_masks_with_freetype(Gfx::Font const& font, RustFFI::FfiGlyphRun const& run, FreeTypeMaskSettings settings, Gfx::Color color, ReadonlySpan<RustFFI::FfiGlyphMaskRequest> requests, void* receiver, GlyphMaskReceiver receive, Vector<FreeTypeLeftOver>& left_over)
{
    return make_masks(font, run, settings, color, requests, Channels::One, false, receiver, receive, left_over);
}

bool make_lcd_glyph_masks_with_freetype(Gfx::Font const& font, RustFFI::FfiGlyphRun const& run, FreeTypeMaskSettings settings, Gfx::FontSubpixelOrder order, Gfx::Color color, ReadonlySpan<RustFFI::FfiGlyphMaskRequest> requests, void* receiver, GlyphMaskReceiver receive, Vector<FreeTypeLeftOver>& left_over)
{
    // A build without LCD filters returns an error here and renders each part from the outline at the place of the part.
#if defined(USE_FONTCONFIG)
    static bool filter_is_set = false;
    if (!filter_is_set) {
        filter_is_set = true;
        if (auto library = FaceCache::the().library())
            (void)FT_Library_SetLcdFilter(library, to_freetype_lcd_filter(Gfx::GlobalFontConfig::the().lcd_filter()));
    }
#endif
    bool is_vertical = order == Gfx::FontSubpixelOrder::VerticalRGB || order == Gfx::FontSubpixelOrder::VerticalBGR;
    bool swaps_parts = order == Gfx::FontSubpixelOrder::BGR || order == Gfx::FontSubpixelOrder::VerticalBGR;
    return make_masks(font, run, settings, color, requests, is_vertical ? Channels::Vertical : Channels::Horizontal, swaps_parts, receiver, receive, left_over);
}

void make_color_glyph_masks_with_freetype(Gfx::Font const& font, RustFFI::FfiGlyphRun const& run, Gfx::Color color, ReadonlySpan<RustFFI::FfiGlyphMaskRequest> requests, void* receiver, GlyphMaskReceiver receive, Vector<FreeTypeLeftOver>& left_over)
{
    auto leave_all = [&](FreeTypeMaskFallback reason) {
        for (size_t i = 0; i < requests.size(); ++i)
            left_over.append({ i, reason });
    };
    if (run.matrix_skew_x != 0 || run.matrix_skew_y != 0 || !(run.matrix_scale_x > 0) || !(run.matrix_scale_y > 0)) {
        leave_all(FreeTypeMaskFallback::ColorGlyphsTransformed);
        return;
    }
    auto size = font.pixel_size() * run.scale;
    if (!(size > 0)) {
        for (size_t i = 0; i < requests.size(); ++i)
            receive(receiver, i, {}, {});
        return;
    }
    auto reason = FreeTypeMaskFallback::FaceNotLoaded;
    auto* face = FaceCache::the().face(font, reason);
    if (!face) {
        leave_all(reason);
        return;
    }
    FT_Bitmap_Size strike {};
    FT_Face strike_face = nullptr;
    if (FT_HAS_COLOR(face) && FT_HAS_FIXED_SIZES(face)) {
        strike_face = FaceCache::the().face_at_strike(font, size * run.matrix_scale_y, strike, reason);
        if (!strike_face) {
            leave_all(reason);
            return;
        }
    }

    auto* hb_font = hb_font_create(font.typeface().harfbuzz_typeface());
    ScopeGuard destroy_hb_font = [&] { hb_font_destroy(hb_font); };
    auto units_per_em = static_cast<int>(hb_face_get_upem(hb_font_get_face(hb_font)));
    hb_font_set_scale(hb_font, units_per_em, units_per_em);
    if (!font.variation_settings().is_empty()) {
        Vector<hb_variation_t> variations;
        for (auto const& axis : font.variation_settings().axes)
            variations.append({ axis.key.to_u32(), axis.value });
        hb_font_set_variations(hb_font, variations.data(), variations.size());
    }

    // Font units, y up, to pixels around the origin of the glyph, y down.
    auto x_scale = size / units_per_em * run.matrix_scale_x;
    auto y_scale = size / units_per_em * run.matrix_scale_y;
    auto skew = synthetic_skew(font);
    for (size_t i = 0; i < requests.size(); ++i) {
        auto const& request = requests[i];
        if (strike_face && !has_colr_glyph(hb_font, request.glyph_id) && make_bitmap_mask(strike_face, strike, font, run, request, color, true, nullptr, i, receiver, receive))
            continue;
        Gfx::AffineTransform font_matrix { x_scale, 0, -skew * x_scale, -y_scale, request.subpixel_x * 0.25f, request.subpixel_y * 0.25f };
        make_painted_mask(hb_font, font.palette(), request.glyph_id, font_matrix, color.with_alpha(255), i, receiver, receive);
    }
}

}
