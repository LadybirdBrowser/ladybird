/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Atomic.h>
#include <AK/Math.h>
#include <AK/NeverDestroyed.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/NumericLimits.h>
#include <AK/ScopeGuard.h>
#include <Compositor/GlyphMasksColr.h>
#include <Compositor/GlyphMasksDirectWrite.h>
#include <LibGfx/AffineTransform.h>
#include <LibGfx/Font/Font.h>
#include <LibGfx/Font/FontTable.h>
#include <LibGfx/Font/Typeface.h>
#include <LibGfx/Rect.h>

#include <ft2build.h>
#include <harfbuzz/hb-ot.h>
#include <harfbuzz/hb.h>
#include FT_FREETYPE_H
#include FT_OUTLINE_H

#include <AK/Windows.h>
#include <dwrite_3.h>
// NB: WRL instead of WinRT, because WinRT reports errors with exceptions.
#include <wrl/client.h>

namespace Compositor {

using Microsoft::WRL::ComPtr;

static constexpr size_t most_faces = 32;

namespace {

// Keeps the font data of a typeface alive while the loader reads it, so there is no need to copy it.
class FontDataOwner final : public IUnknown {
public:
    explicit FontDataOwner(NonnullRefPtr<Gfx::Typeface::FontDataBacking> backing)
        : m_backing(move(backing))
    {
    }

    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID interface_id, void** object) override
    {
        if (interface_id != __uuidof(IUnknown)) {
            *object = nullptr;
            return E_NOINTERFACE;
        }
        AddRef();
        *object = static_cast<IUnknown*>(this);
        return S_OK;
    }

    ULONG STDMETHODCALLTYPE AddRef() override { return ++m_references; }

    ULONG STDMETHODCALLTYPE Release() override
    {
        auto references = --m_references;
        if (references == 0)
            delete this;
        return references;
    }

private:
    ~FontDataOwner() = default;

    Atomic<ULONG> m_references { 1 };
    NonnullRefPtr<Gfx::Typeface::FontDataBacking> m_backing;
};

struct DirectWrite {
    ComPtr<IDWriteFactory6> factory;
    ComPtr<IDWriteInMemoryFontFileLoader> loader;
};

// A private factory and loader for font data in memory. Null before Windows 10 1803, which adds support for face variations.
DirectWrite const* direct_write()
{
    static DirectWrite const* const instance = []() -> DirectWrite const* {
        auto* direct_write = new DirectWrite;
        if (FAILED(DWriteCreateFactory(DWRITE_FACTORY_TYPE_ISOLATED, __uuidof(IDWriteFactory6), reinterpret_cast<IUnknown**>(direct_write->factory.GetAddressOf())))
            || FAILED(direct_write->factory->CreateInMemoryFontFileLoader(&direct_write->loader))
            || FAILED(direct_write->factory->RegisterFontFileLoader(direct_write->loader.Get()))) {
            delete direct_write;
            return nullptr;
        }
        return direct_write;
    }();
    return instance;
}

// A face of font data with the variations of fonts. The entry keeps the data alive.
struct CachedFace {
    AK_MAKE_NONCOPYABLE(CachedFace);
    AK_MAKE_NONMOVABLE(CachedFace);
    AK_ALLOC_WITH_KMALLOC;

public:
    CachedFace() = default;

    RefPtr<Gfx::Typeface::FontDataBacking> backing;
    u32 collection_index { 0 };
    Vector<DWRITE_FONT_AXIS_VALUE> axes;
    ComPtr<IDWriteFontFace> face;
    Optional<DirectWriteMaskFallback> failure;
    u64 last_use { 0 };
};

// The axis values of the named instance, or the default ones, with the variations of the font applied.
Vector<DWRITE_FONT_AXIS_VALUE> axis_values_of(Gfx::Font const& font)
{
    auto* hb_face = hb_font_get_face(font.harfbuzz_font());
    auto axis_count = hb_ot_var_get_axis_count(hb_face);
    if (axis_count == 0)
        return {};
    Vector<hb_ot_var_axis_info_t> axes;
    axes.resize(axis_count);
    hb_ot_var_get_axis_infos(hb_face, 0, &axis_count, axes.data());
    unsigned int coordinate_count = 0;
    auto const* coordinates = hb_font_get_var_coords_design(font.harfbuzz_font(), &coordinate_count);
    Vector<DWRITE_FONT_AXIS_VALUE> values;
    values.ensure_capacity(axis_count);
    for (unsigned int i = 0; i < axis_count; ++i) {
        // The shaping API keeps the first character of a tag in the top byte. The font loader expects it in the bottom one.
        auto tag = axes[i].tag;
        auto direct_write_tag = DWRITE_MAKE_FONT_AXIS_TAG(tag >> 24, (tag >> 16) & 0xff, (tag >> 8) & 0xff, tag & 0xff);
        values.unchecked_append({ direct_write_tag, i < coordinate_count ? coordinates[i] : axes[i].default_value });
    }
    return values;
}

bool same_axes(ReadonlySpan<DWRITE_FONT_AXIS_VALUE> a, ReadonlySpan<DWRITE_FONT_AXIS_VALUE> b)
{
    if (a.size() != b.size())
        return false;
    for (size_t i = 0; i < a.size(); ++i) {
        if (a[i].axisTag != b[i].axisTag || bit_cast<u32>(a[i].value) != bit_cast<u32>(b[i].value))
            return false;
    }
    return true;
}

class FaceCache {
public:
    static FaceCache& the()
    {
        static NeverDestroyed<FaceCache> cache;
        return *cache;
    }

    IDWriteFontFace* face(Gfx::Font const& font, DirectWriteMaskFallback& reason)
    {
        auto const& typeface = font.typeface();
        auto backing = typeface.font_data_backing();
        if (!backing) {
            reason = DirectWriteMaskFallback::NoFontData;
            return nullptr;
        }
        auto axes = axis_values_of(font);
        ++m_clock;
        for (auto& entry : m_faces) {
            if (entry->backing.ptr() != backing.ptr() || entry->collection_index != typeface.collection_index() || !same_axes(entry->axes, axes))
                continue;
            entry->last_use = m_clock;
            if (entry->failure.has_value()) {
                reason = *entry->failure;
                return nullptr;
            }
            return entry->face.Get();
        }

        auto entry = make<CachedFace>();
        entry->backing = backing;
        entry->collection_index = typeface.collection_index();
        entry->axes = move(axes);
        entry->last_use = m_clock;
        if (!load(*entry, typeface.font_data()))
            entry->failure = DirectWriteMaskFallback::FaceNotLoaded;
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
        return added.face.Get();
    }

private:
    friend class AK::NeverDestroyed<FaceCache>;

    FaceCache() = default;

    static bool load(CachedFace& entry, ReadonlyBytes data)
    {
        auto const* dw = direct_write();
        if (!dw || data.size() > NumericLimits<UINT32>::max())
            return false;
        // The font API takes a reference of the owner of the data for as long as it reads it.
        auto* owner = new FontDataOwner(NonnullRefPtr { *entry.backing });
        ScopeGuard release_owner = [&] { owner->Release(); };
        ComPtr<IDWriteFontFile> file;
        if (FAILED(dw->loader->CreateInMemoryFontFileReference(dw->factory.Get(), data.data(), static_cast<UINT32>(data.size()), owner, &file)))
            return false;
        BOOL is_supported = FALSE;
        DWRITE_FONT_FILE_TYPE file_type;
        DWRITE_FONT_FACE_TYPE face_type;
        UINT32 face_count = 0;
        // NB: The upper 16 bits of the index of a typeface select a named instance, whose coordinates the axes hold.
        auto face_index = entry.collection_index & 0xffff;
        if (FAILED(file->Analyze(&is_supported, &file_type, &face_type, &face_count)) || !is_supported || face_index >= face_count)
            return false;
        ComPtr<IDWriteFontFaceReference1> reference;
        if (FAILED(dw->factory->CreateFontFaceReference(file.Get(), face_index, DWRITE_FONT_SIMULATIONS_NONE, entry.axes.data(), static_cast<UINT32>(entry.axes.size()), &reference)))
            return false;
        ComPtr<IDWriteFontFace5> face;
        if (FAILED(reference->CreateFontFace(&face)))
            return false;
        entry.face = face;
        return true;
    }

    Vector<NonnullOwnPtr<CachedFace>> m_faces;
    u64 m_clock { 0 };
};

// The y axis runs down, so a slant that tips the tops of the glyphs toward the end of the line is a negative skew.
float synthetic_skew(Gfx::Font const& font)
{
    auto angle = font.synthesis().oblique_angle;
    return angle != 0 ? -AK::tan(AK::to_radians(angle)) : 0;
}

double synthetic_bold_strength(double size)
{
    auto share = size < 9
        ? mix(1.0 / 32, 1.0 / 24, clamp((size - 5) / 4, 0.0, 1.0))
        : mix(1.0 / 24, 1.0 / 32, clamp((size - 9) / 27, 0.0, 1.0));
    return size * share;
}

struct RenderSettings {
    DWRITE_RENDERING_MODE1 mode { DWRITE_RENDERING_MODE1_NATURAL };
    DWRITE_GRID_FIT_MODE grid_fit { DWRITE_GRID_FIT_MODE_ENABLED };
};

// Page text uses the grid fitting that the face recommends. Canvas text and outline mode are smoothed along both axes without grid fitting.
RenderSettings render_settings_of_run(IDWriteFontFace* face, float size, DWRITE_MATRIX const& transform, RustFFI::FfiGlyphRun const& run)
{
    RenderSettings const outlines { DWRITE_RENDERING_MODE1_NATURAL_SYMMETRIC, DWRITE_GRID_FIT_MODE_DISABLED };
    if (run.canvas_text)
        return outlines;
    bool keeps_axes = (transform.m12 == 0 && transform.m21 == 0) || (transform.m11 == 0 && transform.m22 == 0);
    auto size_along_y = keeps_axes ? size * AK::sqrt(transform.m21 * transform.m21 + transform.m22 * transform.m22) : size;
    ComPtr<IDWriteFontFace3> face3;
    DWRITE_RENDERING_MODE1 mode = DWRITE_RENDERING_MODE1_NATURAL;
    DWRITE_GRID_FIT_MODE grid_fit = DWRITE_GRID_FIT_MODE_DEFAULT;
    if (SUCCEEDED(face->QueryInterface(IID_PPV_ARGS(&face3))))
        (void)face3->GetRecommendedRenderingMode(size_along_y, 96, 96, keeps_axes ? nullptr : &transform, FALSE, DWRITE_OUTLINE_THRESHOLD_ANTIALIASED, DWRITE_MEASURING_MODE_NATURAL, nullptr, &mode, &grid_fit);
    if (mode == DWRITE_RENDERING_MODE1_OUTLINE || mode == DWRITE_RENDERING_MODE1_DEFAULT)
        return outlines;
    return { mode, DWRITE_GRID_FIT_MODE_ENABLED };
}

Vector<u8>& pixel_scratch()
{
    static NeverDestroyed<Vector<u8>> scratch;
    return *scratch;
}

Vector<u8>& mask_scratch()
{
    static NeverDestroyed<Vector<u8>> scratch;
    return *scratch;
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

void receive_covered_part(ReadonlyBytes pixels, Gfx::IntRect rect, size_t bytes_per_pixel, u8 const* coverage, size_t index, void* receiver, GlyphMaskReceiver receive)
{
    auto covered = covered_part(pixels, rect.size(), bytes_per_pixel);
    if (covered.width() > largest_mask_side || covered.height() > largest_mask_side) {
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

bool render_glyph(IDWriteFontFace* face, float size, u16 glyph, DWRITE_MATRIX const& transform, RenderSettings settings, u8 const* coverage, size_t index, void* receiver, GlyphMaskReceiver receive)
{
    FLOAT advance = 0;
    DWRITE_GLYPH_RUN glyph_run {};
    glyph_run.fontFace = face;
    glyph_run.fontEmSize = size;
    glyph_run.glyphCount = 1;
    glyph_run.glyphIndices = &glyph;
    glyph_run.glyphAdvances = &advance;
    ComPtr<IDWriteGlyphRunAnalysis> analysis;
    if (FAILED(direct_write()->factory->CreateGlyphRunAnalysis(&glyph_run, &transform, settings.mode, DWRITE_MEASURING_MODE_NATURAL, settings.grid_fit, DWRITE_TEXT_ANTIALIAS_MODE_GRAYSCALE, 0, 0, &analysis)))
        return false;
    // NB: With grayscale antialiasing, the texture of aliased text holds one byte of coverage per pixel.
    RECT bounds {};
    if (FAILED(analysis->GetAlphaTextureBounds(DWRITE_TEXTURE_ALIASED_1x1, &bounds)))
        return false;
    auto width = static_cast<int>(bounds.right - bounds.left);
    auto height = static_cast<int>(bounds.bottom - bounds.top);
    if (width <= 0 || height <= 0) {
        receive(receiver, index, {}, {});
        return true;
    }
    if (width > largest_mask_side || height > largest_mask_side) {
        receive(receiver, index, { 0, 0, -1, -1 }, {});
        return true;
    }
    auto& pixels = pixel_scratch();
    pixels.resize(static_cast<size_t>(width) * height);
    if (FAILED(analysis->CreateAlphaTexture(DWRITE_TEXTURE_ALIASED_1x1, &bounds, pixels.data(), static_cast<UINT32>(pixels.size()))))
        return false;
    receive_covered_part(pixels, { static_cast<int>(bounds.left), static_cast<int>(bounds.top), width, height }, 1, coverage, index, receiver, receive);
    return true;
}

using OutlineTag = RemovePointer<decltype(FT_Outline::tags)>;
using OutlineIndex = RemovePointer<decltype(FT_Outline::contours)>;

// The outline is in 26.6 pixels with y up. The matrix maps font units, with y up, to pixels around the origin of the glyph, with y down.
struct GlyphOutline {
    Gfx::AffineTransform matrix;
    Vector<FT_Vector> points;
    Vector<OutlineTag> tags;
    Vector<OutlineIndex> contour_ends;

    void add_point(float x, float y, OutlineTag tag)
    {
        float mapped_x = 0;
        float mapped_y = 0;
        matrix.map(x, y, mapped_x, mapped_y);
        // The rasterizer takes coordinates within 32767 pixels. A NaN goes to the upper limit.
        auto to_26_6 = [](float value) { return static_cast<FT_Pos>(AK::round((value < 16384.0f ? max(value, -16384.0f) : 16384.0f) * 64)); };
        points.append({ to_26_6(mapped_x), to_26_6(-mapped_y) });
        tags.append(tag);
    }

    void end_contour()
    {
        size_t start = contour_ends.is_empty() ? 0 : contour_ends.last() + 1;
        if (points.size() > start)
            contour_ends.append(static_cast<OutlineIndex>(points.size() - 1));
    }
};

GlyphOutline& outline_of(void* data)
{
    return *static_cast<GlyphOutline*>(data);
}

hb_draw_funcs_t* outline_draw_funcs()
{
    static auto* funcs = [] {
        auto* funcs = hb_draw_funcs_create();
        hb_draw_funcs_set_move_to_func(funcs, [](hb_draw_funcs_t*, void* data, hb_draw_state_t*, float x, float y, void*) {
            outline_of(data).end_contour();
            outline_of(data).add_point(x, y, FT_CURVE_TAG_ON); }, nullptr, nullptr);
        hb_draw_funcs_set_line_to_func(funcs, [](hb_draw_funcs_t*, void* data, hb_draw_state_t*, float x, float y, void*) { outline_of(data).add_point(x, y, FT_CURVE_TAG_ON); }, nullptr, nullptr);
        hb_draw_funcs_set_quadratic_to_func(funcs, [](hb_draw_funcs_t*, void* data, hb_draw_state_t*, float control_x, float control_y, float x, float y, void*) {
            outline_of(data).add_point(control_x, control_y, FT_CURVE_TAG_CONIC);
            outline_of(data).add_point(x, y, FT_CURVE_TAG_ON); }, nullptr, nullptr);
        hb_draw_funcs_set_cubic_to_func(funcs, [](hb_draw_funcs_t*, void* data, hb_draw_state_t*, float control1_x, float control1_y, float control2_x, float control2_y, float x, float y, void*) {
            outline_of(data).add_point(control1_x, control1_y, FT_CURVE_TAG_CUBIC);
            outline_of(data).add_point(control2_x, control2_y, FT_CURVE_TAG_CUBIC);
            outline_of(data).add_point(x, y, FT_CURVE_TAG_ON); }, nullptr, nullptr);
        hb_draw_funcs_set_close_path_func(funcs, [](hb_draw_funcs_t*, void* data, hb_draw_state_t*, void*) { outline_of(data).end_contour(); }, nullptr, nullptr);
        hb_draw_funcs_make_immutable(funcs);
        return funcs;
    }();
    return funcs;
}

void render_emboldened_glyph(FT_Library library, hb_font_t* hb_font, u16 glyph, Gfx::AffineTransform const& font_matrix, double strength, u8 const* coverage, size_t index, void* receiver, GlyphMaskReceiver receive)
{
    static NeverDestroyed<GlyphOutline> outline;
    outline->matrix = font_matrix;
    outline->points.clear_with_capacity();
    outline->tags.clear_with_capacity();
    outline->contour_ends.clear_with_capacity();
    hb_font_draw_glyph(hb_font, glyph, outline_draw_funcs(), &*outline);
    outline->end_contour();
    if (outline->points.is_empty() || outline->points.size() > NumericLimits<OutlineIndex>::max()) {
        receive(receiver, index, {}, {});
        return;
    }
    FT_Outline ft_outline {};
    ft_outline.n_points = outline->points.size();
    ft_outline.n_contours = outline->contour_ends.size();
    ft_outline.points = outline->points.data();
    ft_outline.tags = outline->tags.data();
    ft_outline.contours = outline->contour_ends.data();
    // The outline grows to the right and up. Moving it back by half of the growth makes it grow on all sides.
    auto growth = static_cast<FT_Pos>(AK::round(strength * 64));
    FT_Outline_EmboldenXY(&ft_outline, growth, growth);
    FT_Outline_Translate(&ft_outline, -growth / 2, -growth / 2);
    FT_BBox box;
    FT_Outline_Get_CBox(&ft_outline, &box);
    auto left = static_cast<int>(box.xMin >> 6);
    auto bottom = static_cast<int>(box.yMin >> 6);
    auto width = static_cast<int>((box.xMax + 63) >> 6) - left;
    auto height = static_cast<int>((box.yMax + 63) >> 6) - bottom;
    if (width <= 0 || height <= 0) {
        receive(receiver, index, {}, {});
        return;
    }
    if (width > largest_mask_side || height > largest_mask_side) {
        receive(receiver, index, { 0, 0, -1, -1 }, {});
        return;
    }
    FT_Outline_Translate(&ft_outline, -left * 64, -bottom * 64);
    auto& pixels = pixel_scratch();
    pixels.resize(static_cast<size_t>(width) * height);
    __builtin_memset(pixels.data(), 0, pixels.size());
    FT_Bitmap bitmap {};
    bitmap.rows = height;
    bitmap.width = width;
    bitmap.pitch = width;
    bitmap.buffer = pixels.data();
    bitmap.num_grays = 256;
    bitmap.pixel_mode = FT_PIXEL_MODE_GRAY;
    if (FT_Outline_Get_Bitmap(library, &ft_outline, &bitmap) != 0) {
        receive(receiver, index, { 0, 0, -1, -1 }, {});
        return;
    }
    // NB: The first row of the bitmap is its top one, and y runs down in the mask.
    receive_covered_part(pixels, { left, -(bottom + height), width, height }, 1, coverage, index, receiver, receive);
}

void make_painted_mask(FT_Library library, hb_font_t* hb_font, Gfx::FontPalette const& palette, u32 glyph_id, Gfx::AffineTransform const& font_matrix, Gfx::Color color, size_t index, void* receiver, GlyphMaskReceiver receive)
{
    hb_glyph_extents_t extents {};
    if (!hb_font_get_glyph_extents(hb_font, glyph_id, &extents) || extents.width == 0 || extents.height == 0) {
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
        if (!paint_color_glyph(library, hb_font, palette, glyph_id, matrix, color, canvas.size(), pixels)) {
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

FT_Library freetype_library()
{
    static FT_Library const library = [] {
        FT_Library library = nullptr;
        if (FT_Init_FreeType(&library) != 0)
            return static_cast<FT_Library>(nullptr);
        return library;
    }();
    return library;
}

// The font gives outlines in font units, with the variations of the font.
hb_font_t* create_font_in_units(Gfx::Font const& font)
{
    auto* hb_font = hb_font_create(font.typeface().harfbuzz_typeface());
    auto units_per_em = static_cast<int>(hb_face_get_upem(hb_font_get_face(hb_font)));
    hb_font_set_scale(hb_font, units_per_em, units_per_em);
    unsigned int coordinate_count = 0;
    if (auto const* coordinates = hb_font_get_var_coords_design(font.harfbuzz_font(), &coordinate_count); coordinate_count > 0)
        hb_font_set_var_coords_design(hb_font, coordinates, coordinate_count);
    return hb_font;
}

}

void make_glyph_masks_with_direct_write(Gfx::Font const& font, RustFFI::FfiGlyphRun const& run, Gfx::Color color, ReadonlySpan<RustFFI::FfiGlyphMaskRequest> requests, void* receiver, GlyphMaskReceiver receive, Vector<DirectWriteLeftOver>& left_over)
{
    auto leave_all = [&](DirectWriteMaskFallback reason) {
        for (size_t i = 0; i < requests.size(); ++i)
            left_over.append({ i, reason });
    };
    auto size = font.pixel_size() * run.scale;
    // The matrix of the run after the skew of a synthetic oblique: x' = m11 x + m21 y and y' = m12 x + m22 y.
    auto skew = synthetic_skew(font);
    DWRITE_MATRIX transform {
        run.matrix_scale_x,
        run.matrix_skew_y,
        run.matrix_scale_x * skew + run.matrix_skew_x,
        run.matrix_skew_y * skew + run.matrix_scale_y,
        0,
        0,
    };
    if (!(size > 0) || transform.m11 * transform.m22 - transform.m12 * transform.m21 == 0) {
        for (size_t i = 0; i < requests.size(); ++i)
            receive(receiver, i, {}, {});
        return;
    }
    auto const* coverage = default_text_coverage[luminance_class_of(color)];

    if (font.synthesis().bold) {
        auto* library = freetype_library();
        if (!library) {
            leave_all(DirectWriteMaskFallback::FaceNotLoaded);
            return;
        }
        auto* hb_font = create_font_in_units(font);
        ScopeGuard destroy_hb_font = [&] { hb_font_destroy(hb_font); };
        auto scale = size / static_cast<float>(hb_face_get_upem(hb_font_get_face(hb_font)));
        auto strength = synthetic_bold_strength(size * AK::sqrt(run.matrix_skew_x * run.matrix_skew_x + run.matrix_scale_y * run.matrix_scale_y));
        for (size_t i = 0; i < requests.size(); ++i) {
            auto const& request = requests[i];
            Gfx::AffineTransform font_matrix { scale * transform.m11, scale * transform.m12, -scale * transform.m21, -scale * transform.m22, request.subpixel_x * 0.25f, request.subpixel_y * 0.25f };
            render_emboldened_glyph(library, hb_font, request.glyph_id, font_matrix, strength, coverage, i, receiver, receive);
        }
        return;
    }

    auto reason = DirectWriteMaskFallback::FaceNotLoaded;
    auto* face = FaceCache::the().face(font, reason);
    if (!face) {
        leave_all(reason);
        return;
    }
    auto settings = render_settings_of_run(face, size, transform, run);
    for (size_t i = 0; i < requests.size(); ++i) {
        auto const& request = requests[i];
        transform.dx = request.subpixel_x * 0.25f;
        transform.dy = request.subpixel_y * 0.25f;
        if (!render_glyph(face, size, request.glyph_id, transform, settings, coverage, i, receiver, receive))
            left_over.append({ i, DirectWriteMaskFallback::GlyphNotRendered });
    }
}

void make_color_glyph_masks_with_direct_write(Gfx::Font const& font, RustFFI::FfiGlyphRun const& run, Gfx::Color color, ReadonlySpan<RustFFI::FfiGlyphMaskRequest> requests, void* receiver, GlyphMaskReceiver receive, Vector<DirectWriteLeftOver>& left_over)
{
    auto leave_all = [&](DirectWriteMaskFallback reason) {
        for (size_t i = 0; i < requests.size(); ++i)
            left_over.append({ i, reason });
    };
    if (run.matrix_skew_x != 0 || run.matrix_skew_y != 0 || !(run.matrix_scale_x > 0) || !(run.matrix_scale_y > 0)) {
        leave_all(DirectWriteMaskFallback::ColorGlyphsTransformed);
        return;
    }
    auto size = font.pixel_size() * run.scale;
    if (!(size > 0)) {
        for (size_t i = 0; i < requests.size(); ++i)
            receive(receiver, i, {}, {});
        return;
    }
    auto* library = freetype_library();
    if (!library) {
        leave_all(DirectWriteMaskFallback::FaceNotLoaded);
        return;
    }
    auto* hb_font = create_font_in_units(font);
    ScopeGuard destroy_hb_font = [&] { hb_font_destroy(hb_font); };
    auto* hb_face = hb_font_get_face(hb_font);
    bool has_bitmaps = Gfx::face_has_table(hb_face, Gfx::FourCC { "CBDT" }) || Gfx::face_has_table(hb_face, Gfx::FourCC { "sbix" });

    // Font units, y up, to pixels around the origin of the glyph, y down.
    auto units_per_em = static_cast<float>(hb_face_get_upem(hb_face));
    auto x_scale = size / units_per_em * run.matrix_scale_x;
    auto y_scale = size / units_per_em * run.matrix_scale_y;
    auto skew = synthetic_skew(font);
    for (size_t i = 0; i < requests.size(); ++i) {
        auto const& request = requests[i];
        if (has_bitmaps && !has_colr_glyph(hb_font, request.glyph_id)) {
            auto* blob = hb_ot_color_glyph_reference_png(hb_font, request.glyph_id);
            bool has_bitmap = hb_blob_get_length(blob) > 0;
            hb_blob_destroy(blob);
            if (has_bitmap) {
                left_over.append({ i, DirectWriteMaskFallback::ColorBitmaps });
                continue;
            }
        }
        Gfx::AffineTransform font_matrix { x_scale, 0, -skew * x_scale, -y_scale, request.subpixel_x * 0.25f, request.subpixel_y * 0.25f };
        make_painted_mask(library, hb_font, font.palette(), request.glyph_id, font_matrix, color.with_alpha(255), i, receiver, receive);
    }
}

}
