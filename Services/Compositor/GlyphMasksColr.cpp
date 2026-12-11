/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/InsertionSort.h>
#include <AK/Math.h>
#include <AK/NeverDestroyed.h>
#include <AK/QuickSort.h>
#include <Compositor/GlyphMasksColr.h>
#include <LibGfx/Rect.h>

#include <harfbuzz/hb-ot.h>
#include <harfbuzz/hb.h>

#include FT_OUTLINE_H

namespace Compositor {

// The stops are sorted by insertion, in a time that grows with the square of their number. A glyph with a longer color line gets no mask.
static constexpr u32 most_color_stops = 256;

static constexpr size_t most_open_groups = 32;

// The layers and clip coverages share this limit. A layer takes 16 bytes and a coverage 1 byte for each pixel.
static constexpr u64 most_live_bytes = 64 * MiB;

// The most pixels that the paints of a glyph can fill, clip and blend, as a bound on the time that the glyph takes.
static constexpr u64 most_painted_pixels = 64 * MiB;

static constexpr u64 most_spare_bytes = 4 * MiB;

namespace {

// A premultiplied color, with channels from 0 to 1.
struct Pixel {
    float r { 0 };
    float g { 0 };
    float b { 0 };
    float a { 0 };

    Pixel operator*(float factor) const { return { r * factor, g * factor, b * factor, a * factor }; }
    Pixel operator+(Pixel other) const { return { r + other.r, g + other.g, b + other.b, a + other.a }; }
};

Pixel premultiplied(hb_color_t color)
{
    auto alpha = hb_color_get_alpha(color) / 255.0f;
    return { hb_color_get_red(color) / 255.0f * alpha, hb_color_get_green(color) / 255.0f * alpha, hb_color_get_blue(color) / 255.0f * alpha, alpha };
}

// Its pixels outside `dirty` are transparent, as are those outside its bounds.
struct Layer {
    Vector<Pixel> pixels;
    Gfx::IntRect bounds;
    Gfx::IntRect dirty;

    Pixel& pixel_at(int x, int y) { return pixels[(y - bounds.y()) * bounds.width() + (x - bounds.x())]; }
    Pixel pixel_or_transparent_at(int x, int y) const { return bounds.contains(x, y) ? pixels[(y - bounds.y()) * bounds.width() + (x - bounds.x())] : Pixel {}; }
};

// A clip, with its coverage kept for its bounds only. A full clip covers all of its bounds and keeps no coverage.
struct Clip {
    Gfx::IntRect bounds;
    Vector<u8> coverage;
    bool full { false };

    u8 coverage_at(int x, int y) const { return full ? 255 : coverage[(y - bounds.y()) * bounds.width() + (x - bounds.x())]; }
};

using OutlineTag = RemovePointer<decltype(FT_Outline::tags)>;
using OutlineIndex = RemovePointer<decltype(FT_Outline::contours)>;

// The buffers are kept from glyph to glyph, and the spare layers are transparent.
struct Canvas {
    FT_Library library { nullptr };
    ReadonlySpan<Gfx::FontPaletteOverride> palette_overrides;
    Gfx::IntSize size;
    Vector<Gfx::AffineTransform> transforms;
    Vector<Clip> clips;
    Vector<Layer> layers;
    Vector<Vector<Pixel>> spare_layers;
    Vector<Vector<u8>> spare_coverages;
    // The outline in 26.6 pixels with y up from the bottom of the canvas.
    Vector<FT_Vector> points;
    Vector<OutlineTag> tags;
    Vector<OutlineIndex> contour_ends;
    bool past_bound { false };
    u64 live_bytes { 0 };
    u64 painted_pixels { 0 };
};

bool take_pixels(Canvas& canvas, Gfx::IntRect rect)
{
    if (canvas.past_bound)
        return false;
    if (!rect.is_empty())
        canvas.painted_pixels += static_cast<u64>(rect.width()) * static_cast<u64>(rect.height());
    if (canvas.painted_pixels > most_painted_pixels)
        canvas.past_bound = true;
    return !canvas.past_bound;
}

Canvas& canvas_of(void* data)
{
    return *static_cast<Canvas*>(data);
}

void add_point(Canvas& canvas, float x, float y, OutlineTag tag)
{
    float mapped_x = 0;
    float mapped_y = 0;
    canvas.transforms.last().map(x, y, mapped_x, mapped_y);
    // The rasterizer takes coordinates within 32767 pixels. A NaN goes to the upper limit.
    auto to_26_6 = [](float value) { return static_cast<FT_Pos>(AK::round((value < 16384.0f ? max(value, -16384.0f) : 16384.0f) * 64)); };
    canvas.points.append({ to_26_6(mapped_x), to_26_6(canvas.size.height() - mapped_y) });
    canvas.tags.append(tag);
}

void end_contour(Canvas& canvas)
{
    size_t start = canvas.contour_ends.is_empty() ? 0 : canvas.contour_ends.last() + 1;
    if (canvas.points.size() > start)
        canvas.contour_ends.append(static_cast<OutlineIndex>(canvas.points.size() - 1));
}

void move_to(hb_draw_funcs_t*, void* data, hb_draw_state_t*, float x, float y, void*)
{
    end_contour(canvas_of(data));
    add_point(canvas_of(data), x, y, FT_CURVE_TAG_ON);
}

void line_to(hb_draw_funcs_t*, void* data, hb_draw_state_t*, float x, float y, void*)
{
    add_point(canvas_of(data), x, y, FT_CURVE_TAG_ON);
}

void quadratic_to(hb_draw_funcs_t*, void* data, hb_draw_state_t*, float control_x, float control_y, float x, float y, void*)
{
    add_point(canvas_of(data), control_x, control_y, FT_CURVE_TAG_CONIC);
    add_point(canvas_of(data), x, y, FT_CURVE_TAG_ON);
}

void cubic_to(hb_draw_funcs_t*, void* data, hb_draw_state_t*, float control1_x, float control1_y, float control2_x, float control2_y, float x, float y, void*)
{
    add_point(canvas_of(data), control1_x, control1_y, FT_CURVE_TAG_CUBIC);
    add_point(canvas_of(data), control2_x, control2_y, FT_CURVE_TAG_CUBIC);
    add_point(canvas_of(data), x, y, FT_CURVE_TAG_ON);
}

void close_path(hb_draw_funcs_t*, void* data, hb_draw_state_t*, void*)
{
    end_contour(canvas_of(data));
}

hb_draw_funcs_t* draw_funcs()
{
    static auto* funcs = [] {
        auto* funcs = hb_draw_funcs_create();
        hb_draw_funcs_set_move_to_func(funcs, move_to, nullptr, nullptr);
        hb_draw_funcs_set_line_to_func(funcs, line_to, nullptr, nullptr);
        hb_draw_funcs_set_quadratic_to_func(funcs, quadratic_to, nullptr, nullptr);
        hb_draw_funcs_set_cubic_to_func(funcs, cubic_to, nullptr, nullptr);
        hb_draw_funcs_set_close_path_func(funcs, close_path, nullptr, nullptr);
        hb_draw_funcs_make_immutable(funcs);
        return funcs;
    }();
    return funcs;
}

void push_outline_clip(Canvas& canvas)
{
    end_contour(canvas);
    auto const& parent = canvas.clips.last();
    Clip clip;
    if (!canvas.spare_coverages.is_empty())
        clip.coverage = canvas.spare_coverages.take_last();
    clip.coverage.clear_with_capacity();
    auto height = canvas.size.height();
    FT_Outline outline {};
    if (!canvas.points.is_empty() && canvas.points.size() <= NumericLimits<OutlineIndex>::max()) {
        outline.n_points = canvas.points.size();
        outline.n_contours = canvas.contour_ends.size();
        outline.points = canvas.points.data();
        outline.tags = canvas.tags.data();
        outline.contours = canvas.contour_ends.data();
        FT_BBox box;
        FT_Outline_Get_CBox(&outline, &box);
        auto left = static_cast<int>(box.xMin >> 6);
        auto right = static_cast<int>((box.xMax + 63) >> 6);
        auto top = height - static_cast<int>((box.yMax + 63) >> 6);
        auto bottom = height - static_cast<int>(box.yMin >> 6);
        clip.bounds = Gfx::IntRect { left, top, right - left, bottom - top }.intersected(parent.bounds);
    }
    auto bytes = clip.bounds.is_empty() ? 0 : static_cast<u64>(clip.bounds.width()) * static_cast<u64>(clip.bounds.height());
    if (canvas.live_bytes + bytes > most_live_bytes)
        canvas.past_bound = true;
    if (!take_pixels(canvas, clip.bounds))
        clip.bounds = {};
    if (!clip.bounds.is_empty()) {
        auto width = clip.bounds.width();
        clip.coverage.resize_and_keep_capacity(static_cast<size_t>(width) * clip.bounds.height());
        canvas.live_bytes += clip.coverage.size();
        FT_Outline_Translate(&outline, -clip.bounds.x() * 64, -(height - clip.bounds.bottom()) * 64);
        FT_Bitmap bitmap {};
        bitmap.rows = clip.bounds.height();
        bitmap.width = width;
        bitmap.pitch = width;
        bitmap.buffer = clip.coverage.data();
        bitmap.num_grays = 256;
        bitmap.pixel_mode = FT_PIXEL_MODE_GRAY;
        (void)FT_Outline_Get_Bitmap(canvas.library, &outline, &bitmap);
        if (!parent.full) {
            for (int y = clip.bounds.top(); y < clip.bounds.bottom(); ++y) {
                for (int x = clip.bounds.left(); x < clip.bounds.right(); ++x) {
                    auto& value = clip.coverage[(y - clip.bounds.y()) * width + (x - clip.bounds.x())];
                    value = (value * parent.coverage_at(x, y) + 127) / 255;
                }
            }
        }
    }
    canvas.points.clear_with_capacity();
    canvas.tags.clear_with_capacity();
    canvas.contour_ends.clear_with_capacity();
    canvas.clips.append(move(clip));
}

template<typename PaintAt>
void fill(Canvas& canvas, PaintAt paint_at)
{
    auto const& clip = canvas.clips.last();
    auto& layer = canvas.layers.last();
    auto area = clip.bounds.intersected(layer.bounds);
    if (!take_pixels(canvas, area) || area.is_empty())
        return;
    for (int y = area.top(); y < area.bottom(); ++y) {
        for (int x = area.left(); x < area.right(); ++x) {
            auto coverage = clip.coverage_at(x, y);
            if (coverage == 0)
                continue;
            auto source = paint_at(x + 0.5f, y + 0.5f) * (coverage / 255.0f);
            auto& destination = layer.pixel_at(x, y);
            destination = source + destination * (1 - source.a);
        }
    }
    layer.dirty.unite(area);
}

// The colors of a color line, premultiplied, at even steps from its first stop to its last, and how it extends.
struct ColorLine {
    float start { 0 };
    float length { 0 };
    hb_paint_extend_t extend { HB_PAINT_EXTEND_PAD };
    Array<Pixel, 256> steps;

    Pixel at(float position) const
    {
        auto t = length > 0 ? (position - start) / length : (position < start ? 0.0f : 1.0f);
        if (extend == HB_PAINT_EXTEND_REPEAT) {
            t -= AK::floor(t);
        } else if (extend == HB_PAINT_EXTEND_REFLECT) {
            t -= 2 * AK::floor(t / 2);
            if (t > 1)
                t = 2 - t;
        }
        if (!(t > 0))
            return steps[0];
        return steps[static_cast<size_t>(min(t, 1.0f) * 255 + 0.5f)];
    }
};

// https://learn.microsoft.com/en-us/typography/opentype/spec/colr#color-lines
Optional<ColorLine> read_color_line(Canvas& canvas, hb_color_line_t* color_line)
{
    auto count = hb_color_line_get_color_stops(color_line, 0, nullptr, nullptr);
    if (count == 0)
        return {};
    if (count > most_color_stops) {
        canvas.past_bound = true;
        return {};
    }
    Vector<hb_color_stop_t, 16> stops;
    stops.resize(count);
    hb_color_line_get_color_stops(color_line, 0, &count, stops.data());
    stops.shrink(count);
    // NB: Stops at the same offset keep their order, which makes a hard edge.
    insertion_sort(stops, [](auto const& a, auto const& b) { return a.offset < b.offset; });
    ColorLine line;
    line.extend = hb_color_line_get_extend(color_line);
    line.start = stops.first().offset;
    line.length = stops.last().offset - line.start;
    // The colors are interpolated as the palette stores them, with premultiplied alpha. Tied padded stops use the first below them and the
    // last from then on.
    if (line.length <= 0) {
        if (line.extend != HB_PAINT_EXTEND_PAD)
            return {};
        line.steps.fill(premultiplied(stops.last().color));
        line.steps[0] = premultiplied(stops.first().color);
        return line;
    }
    size_t segment = 0;
    for (size_t i = 0; i < line.steps.size(); ++i) {
        auto offset = line.start + line.length * static_cast<float>(i) / 255;
        while (segment + 2 < stops.size() && stops[segment + 1].offset < offset)
            ++segment;
        auto const& from = stops[segment];
        auto const& to = stops[min(segment + 1, stops.size() - 1)];
        auto span = to.offset - from.offset;
        auto t = span > 0 ? clamp((offset - from.offset) / span, 0.0f, 1.0f) : 1.0f;
        line.steps[i] = premultiplied(from.color) * (1 - t) + premultiplied(to.color) * t;
    }
    return line;
}

template<typename PositionAt>
void fill_gradient(Canvas& canvas, hb_color_line_t* color_line, PositionAt position_at)
{
    if (canvas.past_bound)
        return;
    auto line = read_color_line(canvas, color_line);
    auto inverse = canvas.transforms.last().inverse();
    if (!line.has_value() || !inverse.has_value())
        return;
    fill(canvas, [&](float x, float y) -> Pixel {
        float gradient_x = 0;
        float gradient_y = 0;
        inverse->map(x, y, gradient_x, gradient_y);
        auto position = position_at(static_cast<double>(gradient_x), static_cast<double>(gradient_y));
        if (!position.has_value())
            return {};
        return line->at(static_cast<float>(*position));
    });
}

// https://learn.microsoft.com/en-us/typography/opentype/spec/colr#linear-gradients
void paint_linear_gradient(hb_paint_funcs_t*, void* data, hb_color_line_t* color_line, float x0, float y0, float x1, float y1, float x2, float y2, void*)
{
    double normal_x = y2 - y0;
    double normal_y = x0 - x2;
    auto length = (x1 - x0) * normal_x + (y1 - y0) * normal_y;
    if (length == 0)
        return;
    fill_gradient(canvas_of(data), color_line, [&](double x, double y) -> Optional<double> {
        return ((x - x0) * normal_x + (y - y0) * normal_y) / length;
    });
}

// https://learn.microsoft.com/en-us/typography/opentype/spec/colr#radial-gradients
void paint_radial_gradient(hb_paint_funcs_t*, void* data, hb_color_line_t* color_line, float x0, float y0, float r0, float x1, float y1, float r1, void*)
{
    // A point takes the largest t whose interpolated circle passes through the point with a radius of 0 or more.
    double center_x = x1 - x0;
    double center_y = y1 - y0;
    double radius = r1 - r0;
    auto a = center_x * center_x + center_y * center_y - radius * radius;
    fill_gradient(canvas_of(data), color_line, [&](double x, double y) -> Optional<double> {
        auto point_x = x - x0;
        auto point_y = y - y0;
        auto b = point_x * center_x + point_y * center_y + r0 * radius;
        auto c = point_x * point_x + point_y * point_y - static_cast<double>(r0) * r0;
        double t = 0;
        if (a == 0) {
            if (b == 0)
                return {};
            t = c / (2 * b);
        } else {
            auto discriminant = b * b - a * c;
            if (discriminant < 0)
                return {};
            auto root = AK::sqrt(discriminant);
            auto larger = max((b + root) / a, (b - root) / a);
            t = r0 + larger * radius >= 0 ? larger : min((b + root) / a, (b - root) / a);
        }
        if (r0 + t * radius < 0)
            return {};
        return t;
    });
}

// https://learn.microsoft.com/en-us/typography/opentype/spec/colr#sweep-gradients
void paint_sweep_gradient(hb_paint_funcs_t*, void* data, hb_color_line_t* color_line, float center_x, float center_y, float start_angle, float end_angle, void*)
{
    // The angles run counter-clockwise from the x axis, in the space of the font, whose y axis runs up.
    double span = end_angle - start_angle;
    if (span == 0)
        return;
    fill_gradient(canvas_of(data), color_line, [&](double x, double y) -> Optional<double> {
        auto angle = AK::atan2(y - center_y, x - center_x);
        if (angle < 0)
            angle += 2 * AK::Pi<double>;
        return (angle - start_angle) / span;
    });
}

void paint_color(hb_paint_funcs_t*, void* data, hb_bool_t, hb_color_t color, void*)
{
    auto pixel = premultiplied(color);
    fill(canvas_of(data), [&](float, float) { return pixel; });
}

void push_transform(hb_paint_funcs_t*, void* data, float xx, float yx, float xy, float yy, float dx, float dy, void*)
{
    auto& canvas = canvas_of(data);
    auto transform = canvas.transforms.last();
    transform.multiply({ xx, yx, xy, yy, dx, dy });
    canvas.transforms.append(transform);
}

void pop_transform(hb_paint_funcs_t*, void* data, void*)
{
    auto& canvas = canvas_of(data);
    if (canvas.transforms.size() > 1)
        canvas.transforms.take_last();
}

void push_clip_glyph(hb_paint_funcs_t*, void* data, hb_codepoint_t glyph, hb_font_t* font, void*)
{
    hb_font_draw_glyph(font, glyph, draw_funcs(), data);
    push_outline_clip(canvas_of(data));
}

void push_clip_rectangle(hb_paint_funcs_t*, void* data, float x_min, float y_min, float x_max, float y_max, void*)
{
    auto& canvas = canvas_of(data);
    add_point(canvas, x_min, y_min, FT_CURVE_TAG_ON);
    add_point(canvas, x_max, y_min, FT_CURVE_TAG_ON);
    add_point(canvas, x_max, y_max, FT_CURVE_TAG_ON);
    add_point(canvas, x_min, y_max, FT_CURVE_TAG_ON);
    push_outline_clip(canvas);
}

void pop_clip(hb_paint_funcs_t*, void* data, void*)
{
    auto& canvas = canvas_of(data);
    if (canvas.clips.size() <= 1)
        return;
    auto clip = canvas.clips.take_last();
    canvas.live_bytes -= clip.coverage.size();
    canvas.spare_coverages.append(move(clip.coverage));
}

void push_group(hb_paint_funcs_t*, void* data, void*)
{
    auto& canvas = canvas_of(data);
    Layer layer;
    layer.bounds = canvas.clips.last().bounds.intersected({ {}, canvas.size });
    auto bytes = static_cast<u64>(layer.bounds.width()) * static_cast<u64>(layer.bounds.height()) * sizeof(Pixel);
    if (layer.bounds.is_empty())
        bytes = 0;
    if (canvas.layers.size() > most_open_groups || canvas.live_bytes + bytes > most_live_bytes)
        canvas.past_bound = true;
    if (canvas.past_bound) {
        layer.bounds = {};
        bytes = 0;
    }
    if (!canvas.spare_layers.is_empty())
        layer.pixels = canvas.spare_layers.take_last();
    layer.pixels.resize_and_keep_capacity(bytes / sizeof(Pixel));
    canvas.live_bytes += bytes;
    canvas.layers.append(move(layer));
}

void release_layer(Canvas& canvas, Layer& layer)
{
    for (int y = layer.dirty.top(); y < layer.dirty.bottom(); ++y) {
        for (int x = layer.dirty.left(); x < layer.dirty.right(); ++x)
            layer.pixel_at(x, y) = {};
    }
    canvas.live_bytes -= layer.pixels.size() * sizeof(Pixel);
    canvas.spare_layers.append(move(layer.pixels));
}

struct Rgb {
    float r { 0 };
    float g { 0 };
    float b { 0 };
};

// https://drafts.fxtf.org/compositing/#blendingseparable
float blend_channel(float backdrop, float source, hb_paint_composite_mode_t mode)
{
    switch (mode) {
    case HB_PAINT_COMPOSITE_MODE_MULTIPLY:
        return backdrop * source;
    case HB_PAINT_COMPOSITE_MODE_SCREEN:
        return backdrop + source - backdrop * source;
    case HB_PAINT_COMPOSITE_MODE_OVERLAY:
        return blend_channel(source, backdrop, HB_PAINT_COMPOSITE_MODE_HARD_LIGHT);
    case HB_PAINT_COMPOSITE_MODE_DARKEN:
        return min(backdrop, source);
    case HB_PAINT_COMPOSITE_MODE_LIGHTEN:
        return max(backdrop, source);
    case HB_PAINT_COMPOSITE_MODE_COLOR_DODGE:
        if (backdrop <= 0)
            return 0;
        return source >= 1 ? 1 : min(1.0f, backdrop / (1 - source));
    case HB_PAINT_COMPOSITE_MODE_COLOR_BURN:
        if (backdrop >= 1)
            return 1;
        return source <= 0 ? 0 : 1 - min(1.0f, (1 - backdrop) / source);
    case HB_PAINT_COMPOSITE_MODE_HARD_LIGHT:
        return source <= 0.5f ? backdrop * 2 * source : blend_channel(backdrop, 2 * source - 1, HB_PAINT_COMPOSITE_MODE_SCREEN);
    case HB_PAINT_COMPOSITE_MODE_SOFT_LIGHT: {
        if (source <= 0.5f)
            return backdrop - (1 - 2 * source) * backdrop * (1 - backdrop);
        auto d = backdrop <= 0.25f ? ((16 * backdrop - 12) * backdrop + 4) * backdrop : AK::sqrt(backdrop);
        return backdrop + (2 * source - 1) * (d - backdrop);
    }
    case HB_PAINT_COMPOSITE_MODE_DIFFERENCE:
        return AK::abs(backdrop - source);
    case HB_PAINT_COMPOSITE_MODE_EXCLUSION:
        return backdrop + source - 2 * backdrop * source;
    default:
        return source;
    }
}

// https://drafts.fxtf.org/compositing/#blendingnonseparable
float luminosity(Rgb color)
{
    return 0.3f * color.r + 0.59f * color.g + 0.11f * color.b;
}

Rgb with_luminosity(Rgb color, float target)
{
    auto shift = target - luminosity(color);
    Rgb shifted { color.r + shift, color.g + shift, color.b + shift };
    auto lum = luminosity(shifted);
    auto lowest = min(shifted.r, min(shifted.g, shifted.b));
    auto highest = max(shifted.r, max(shifted.g, shifted.b));
    auto scale = 1.0f;
    if (lowest < 0)
        scale *= lum / (lum - lowest);
    if (highest > 1)
        scale *= (1 - lum) / (highest - lum);
    return { lum + (shifted.r - lum) * scale, lum + (shifted.g - lum) * scale, lum + (shifted.b - lum) * scale };
}

float saturation(Rgb color)
{
    return max(color.r, max(color.g, color.b)) - min(color.r, min(color.g, color.b));
}

Rgb with_saturation(Rgb color, float target)
{
    Array<float*, 3> channels { &color.r, &color.g, &color.b };
    insertion_sort(channels, [](float* a, float* b) { return *a < *b; });
    if (*channels[2] > *channels[0]) {
        *channels[1] = (*channels[1] - *channels[0]) * target / (*channels[2] - *channels[0]);
        *channels[2] = target;
    } else {
        *channels[1] = 0;
        *channels[2] = 0;
    }
    *channels[0] = 0;
    return color;
}

// https://drafts.fxtf.org/compositing/#generalformula
Pixel blend(Pixel source, Pixel destination, hb_paint_composite_mode_t mode)
{
    auto unpremultiplied = [](Pixel pixel) -> Rgb {
        if (pixel.a <= 0)
            return {};
        return { pixel.r / pixel.a, pixel.g / pixel.a, pixel.b / pixel.a };
    };
    auto source_color = unpremultiplied(source);
    auto backdrop = unpremultiplied(destination);
    Rgb mixed;
    switch (mode) {
    case HB_PAINT_COMPOSITE_MODE_HSL_HUE:
        mixed = with_luminosity(with_saturation(source_color, saturation(backdrop)), luminosity(backdrop));
        break;
    case HB_PAINT_COMPOSITE_MODE_HSL_SATURATION:
        mixed = with_luminosity(with_saturation(backdrop, saturation(source_color)), luminosity(backdrop));
        break;
    case HB_PAINT_COMPOSITE_MODE_HSL_COLOR:
        mixed = with_luminosity(source_color, luminosity(backdrop));
        break;
    case HB_PAINT_COMPOSITE_MODE_HSL_LUMINOSITY:
        mixed = with_luminosity(backdrop, luminosity(source_color));
        break;
    default:
        mixed = { blend_channel(backdrop.r, source_color.r, mode), blend_channel(backdrop.g, source_color.g, mode), blend_channel(backdrop.b, source_color.b, mode) };
        break;
    }
    auto both = source.a * destination.a;
    return {
        source.r * (1 - destination.a) + destination.r * (1 - source.a) + both * mixed.r,
        source.g * (1 - destination.a) + destination.g * (1 - source.a) + both * mixed.g,
        source.b * (1 - destination.a) + destination.b * (1 - source.a) + both * mixed.b,
        source.a + destination.a - both,
    };
}

// https://drafts.fxtf.org/compositing/#porterduffcompositingoperators
enum class Factor : u8 {
    Zero,
    One,
    Alpha,
    InverseAlpha,
};

constexpr Array<Array<Factor, 2>, HB_PAINT_COMPOSITE_MODE_XOR + 1> porter_duff_factors { {
    { Factor::Zero, Factor::Zero },
    { Factor::One, Factor::Zero },
    { Factor::Zero, Factor::One },
    { Factor::One, Factor::InverseAlpha },
    { Factor::InverseAlpha, Factor::One },
    { Factor::Alpha, Factor::Zero },
    { Factor::Zero, Factor::Alpha },
    { Factor::InverseAlpha, Factor::Zero },
    { Factor::Zero, Factor::InverseAlpha },
    { Factor::Alpha, Factor::InverseAlpha },
    { Factor::InverseAlpha, Factor::Alpha },
    { Factor::InverseAlpha, Factor::InverseAlpha },
} };

float factor_value(Factor factor, float other_alpha)
{
    switch (factor) {
    case Factor::Zero:
        return 0;
    case Factor::One:
        return 1;
    case Factor::Alpha:
        return other_alpha;
    case Factor::InverseAlpha:
        return 1 - other_alpha;
    }
    VERIFY_NOT_REACHED();
}

Pixel composite(Pixel source, Pixel destination, hb_paint_composite_mode_t mode)
{
    if (mode == HB_PAINT_COMPOSITE_MODE_PLUS) {
        auto sum = source + destination;
        return { min(sum.r, 1.0f), min(sum.g, 1.0f), min(sum.b, 1.0f), min(sum.a, 1.0f) };
    }
    if (mode > HB_PAINT_COMPOSITE_MODE_XOR)
        return blend(source, destination, mode);
    auto const& factors = porter_duff_factors[mode];
    return source * factor_value(factors[0], destination.a) + destination * factor_value(factors[1], source.a);
}

void pop_group(hb_paint_funcs_t*, void* data, hb_paint_composite_mode_t mode, void*)
{
    auto& canvas = canvas_of(data);
    if (canvas.layers.size() <= 1)
        return;
    auto source = canvas.layers.take_last();
    auto& destination = canvas.layers.last();
    // NB: Modes other than source-over change the destination where the source is transparent too.
    auto area = mode == HB_PAINT_COMPOSITE_MODE_SRC_OVER ? source.dirty : source.dirty.united(destination.dirty);
    area.intersect(destination.bounds);
    if (take_pixels(canvas, area) && !area.is_empty()) {
        for (int y = area.top(); y < area.bottom(); ++y) {
            for (int x = area.left(); x < area.right(); ++x) {
                auto& pixel = destination.pixel_at(x, y);
                pixel = composite(source.pixel_or_transparent_at(x, y), pixel, mode);
            }
        }
        destination.dirty.unite(area);
    }
    release_layer(canvas, source);
}

hb_bool_t custom_palette_color(hb_paint_funcs_t*, void* data, unsigned index, hb_color_t* color, void*)
{
    for (auto const& entry : static_cast<Canvas*>(data)->palette_overrides) {
        if (entry.index != index)
            continue;
        *color = HB_COLOR(entry.color.blue(), entry.color.green(), entry.color.red(), entry.color.alpha());
        return true;
    }
    return false;
}

hb_paint_funcs_t* paint_funcs()
{
    static auto* funcs = [] {
        auto* funcs = hb_paint_funcs_create();
        hb_paint_funcs_set_push_transform_func(funcs, push_transform, nullptr, nullptr);
        hb_paint_funcs_set_pop_transform_func(funcs, pop_transform, nullptr, nullptr);
        hb_paint_funcs_set_push_clip_glyph_func(funcs, push_clip_glyph, nullptr, nullptr);
        hb_paint_funcs_set_push_clip_rectangle_func(funcs, push_clip_rectangle, nullptr, nullptr);
        hb_paint_funcs_set_pop_clip_func(funcs, pop_clip, nullptr, nullptr);
        hb_paint_funcs_set_custom_palette_color_func(funcs, custom_palette_color, nullptr, nullptr);
        hb_paint_funcs_set_color_func(funcs, paint_color, nullptr, nullptr);
        hb_paint_funcs_set_linear_gradient_func(funcs, paint_linear_gradient, nullptr, nullptr);
        hb_paint_funcs_set_radial_gradient_func(funcs, paint_radial_gradient, nullptr, nullptr);
        hb_paint_funcs_set_sweep_gradient_func(funcs, paint_sweep_gradient, nullptr, nullptr);
        hb_paint_funcs_set_push_group_func(funcs, push_group, nullptr, nullptr);
        hb_paint_funcs_set_pop_group_func(funcs, pop_group, nullptr, nullptr);
        hb_paint_funcs_make_immutable(funcs);
        return funcs;
    }();
    return funcs;
}

u8 to_byte(float value)
{
    if (!(value > 0))
        return 0;
    return static_cast<u8>(min(value, 1.0f) * 255 + 0.5f);
}

}

bool has_colr_glyph(hb_font_t* font, u32 glyph_id)
{
    auto* face = hb_font_get_face(font);
    return hb_ot_color_glyph_has_paint(face, glyph_id) || hb_ot_color_glyph_get_layers(face, glyph_id, 0, nullptr, nullptr) > 0;
}

bool paint_color_glyph(FT_Library library, hb_font_t* font, Gfx::FontPalette const& palette, u32 glyph_id, Gfx::AffineTransform const& transform, Gfx::Color foreground, Gfx::IntSize size, Vector<u8>& bgra)
{
    // NB: The GPU painter makes masks on one thread only, so one canvas serves all glyphs.
    static NeverDestroyed<Canvas> scratch;
    auto& canvas = *scratch;
    canvas.library = library;
    canvas.size = size;
    canvas.past_bound = false;
    canvas.live_bytes = 0;
    canvas.painted_pixels = 0;
    canvas.transforms.clear_with_capacity();
    canvas.transforms.append(transform);
    canvas.clips.clear_with_capacity();
    canvas.clips.append({ .bounds = { {}, size }, .coverage = {}, .full = true });
    push_group(nullptr, &canvas, nullptr);

    auto foreground_color = HB_COLOR(foreground.blue(), foreground.green(), foreground.red(), foreground.alpha());
    if (has_colr_glyph(font, glyph_id)) {
        canvas.palette_overrides = palette.overrides.span();
        hb_font_paint_glyph(font, glyph_id, paint_funcs(), &canvas, palette.index, foreground_color);
        canvas.palette_overrides = {};
    } else {
        push_clip_glyph(nullptr, &canvas, glyph_id, font, nullptr);
        paint_color(nullptr, &canvas, true, foreground_color, nullptr);
    }
    // The painter pops any layers and clips that a broken font leaves open.
    while (canvas.clips.size() > 1)
        pop_clip(nullptr, &canvas, nullptr);
    while (canvas.layers.size() > 1)
        pop_group(nullptr, &canvas, HB_PAINT_COMPOSITE_MODE_SRC_OVER, nullptr);

    auto base = canvas.layers.take_last();
    bgra.clear_with_capacity();
    bgra.resize_and_keep_capacity(static_cast<size_t>(size.width()) * size.height() * 4);
    for (int y = base.dirty.top(); y < base.dirty.bottom(); ++y) {
        for (int x = base.dirty.left(); x < base.dirty.right(); ++x) {
            auto const& pixel = base.pixel_at(x, y);
            auto* out = &bgra[(static_cast<size_t>(y) * size.width() + x) * 4];
            out[3] = to_byte(pixel.a);
            out[0] = min(out[3], to_byte(pixel.b));
            out[1] = min(out[3], to_byte(pixel.g));
            out[2] = min(out[3], to_byte(pixel.r));
        }
    }
    release_layer(canvas, base);
    quick_sort(canvas.spare_layers, [](auto const& a, auto const& b) { return a.capacity() < b.capacity(); });
    quick_sort(canvas.spare_coverages, [](auto const& a, auto const& b) { return a.capacity() < b.capacity(); });
    u64 kept_bytes = 0;
    auto keep = [&](u64 bytes) {
        kept_bytes += bytes;
        return kept_bytes <= most_spare_bytes;
    };
    canvas.spare_layers.remove_all_matching([&](auto const& pixels) { return !keep(pixels.capacity() * sizeof(Pixel)); });
    canvas.spare_coverages.remove_all_matching([&](auto const& coverage) { return !keep(coverage.capacity()); });
    return !canvas.past_bound;
}

}
