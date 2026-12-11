/*
 * Copyright (c) 2024-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/ByteReader.h>
#include <Compositor/BitmapExport.h>
#include <Compositor/CompositorCoreRustFFI.h>
#include <Compositor/CompositorState.h>
#include <Compositor/SkiaUtils.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/ColorSpace.h>

#include <core/SkCanvas.h>
#include <core/SkColorSpace.h>
#include <core/SkImage.h>
#include <core/SkSurface.h>

namespace Gfx {

StringView export_format_name(ExportFormat format)
{
    switch (format) {
#define ENUMERATE_EXPORT_FORMAT(format) \
    case Gfx::ExportFormat::format:     \
        return #format##sv;
        ENUMERATE_EXPORT_FORMATS(ENUMERATE_EXPORT_FORMAT)
#undef ENUMERATE_EXPORT_FORMAT
    }
    VERIFY_NOT_REACHED();
}

static int bytes_per_pixel_for_export_format(ExportFormat format)
{
    switch (format) {
    case ExportFormat::Luminance8:
    case ExportFormat::Alpha8:
    case ExportFormat::Red8:
        return 1;
    case ExportFormat::LuminanceAlpha88:
    case ExportFormat::RG88:
    case ExportFormat::RGB565:
    case ExportFormat::RGBA5551:
    case ExportFormat::RGBA4444:
        return 2;
    case ExportFormat::RGB888:
        return 3;
    case ExportFormat::RGBA8888:
        return 4;
    case ExportFormat::Luminance32F:
    case ExportFormat::Alpha32F:
    case ExportFormat::Red32F:
        return sizeof(float);
    case ExportFormat::LuminanceAlpha32F:
    case ExportFormat::RG32F:
        return 2 * sizeof(float);
    case ExportFormat::RGB32F:
        return 3 * sizeof(float);
    case ExportFormat::RGBA32F:
        return 4 * sizeof(float);
    case ExportFormat::Luminance16F:
    case ExportFormat::Alpha16F:
    case ExportFormat::Red16F:
        return sizeof(f16);
    case ExportFormat::LuminanceAlpha16F:
    case ExportFormat::RG16F:
        return 2 * sizeof(f16);
    case ExportFormat::RGB16F:
        return 3 * sizeof(f16);
    case ExportFormat::RGBA16F:
        return 4 * sizeof(f16);
    default:
        VERIFY_NOT_REACHED();
    }
}

static SkColorType export_format_to_skia_color_type(ExportFormat format)
{
    switch (format) {
    case ExportFormat::Alpha8:
        return SkColorType::kAlpha_8_SkColorType;
    case ExportFormat::RGB565:
        return SkColorType::kRGB_565_SkColorType;
    case ExportFormat::RGBA4444:
        return SkColorType::kARGB_4444_SkColorType;
    case ExportFormat::Luminance8:
    case ExportFormat::LuminanceAlpha88:
    case ExportFormat::Red8:
    case ExportFormat::RG88:
    case ExportFormat::RGBA5551:
    case ExportFormat::RGB888:
    case ExportFormat::Luminance32F:
    case ExportFormat::LuminanceAlpha32F:
    case ExportFormat::Alpha32F:
    case ExportFormat::Red32F:
    case ExportFormat::RG32F:
    case ExportFormat::RGB32F:
    case ExportFormat::Luminance16F:
    case ExportFormat::LuminanceAlpha16F:
    case ExportFormat::Alpha16F:
    case ExportFormat::Red16F:
    case ExportFormat::RG16F:
    case ExportFormat::RGB16F:
    case ExportFormat::RGBA16F:
        // These need to be converted manually because Skia has no color type for them.
        VERIFY_NOT_REACHED();
    case ExportFormat::RGBA8888:
        return SkColorType::kRGBA_8888_SkColorType;
    case ExportFormat::RGBA32F:
        return SkColorType::kRGBA_F32_SkColorType;
    default:
        VERIFY_NOT_REACHED();
    }
}

static ErrorOr<void> draw_bitmap_into_pixels(Bitmap const& bitmap, ColorSpace const& color_space, SkColorType color_type, int flags, int width, int height, void* pixels, size_t pitch)
{
    auto image = sk_image_from_bitmap(bitmap, color_space);
    if (!image)
        return Error::from_string_literal("Failed to create a Skia image for this Bitmap");

    auto image_info = SkImageInfo::Make(
        width,
        height,
        color_type,
        flags & ExportFlags::PremultiplyAlpha ? SkAlphaType::kPremul_SkAlphaType : SkAlphaType::kUnpremul_SkAlphaType,
        SkColorSpace::MakeSRGB());
    if (color_type == SkColorType::kRGBA_F32_SkColorType && width == bitmap.width() && height == bitmap.height()) {
        if (!image->readPixels(nullptr, image_info, pixels, pitch, 0, 0))
            return Error::from_string_literal("Failed to read the bitmap into floating-point pixels");
        if (flags & ExportFlags::FlipY) {
            auto* bytes = static_cast<u8*>(pixels);
            auto row_size = image_info.minRowBytes();
            for (int y = 0; y < height / 2; ++y) {
                auto* top = bytes + y * pitch;
                auto* bottom = bytes + (height - y - 1) * pitch;
                for (size_t offset = 0; offset < row_size; ++offset)
                    swap(top[offset], bottom[offset]);
            }
        }
        return {};
    }
    auto surface = SkSurfaces::WrapPixels(image_info, pixels, pitch);
    if (!surface)
        return Error::from_string_literal("Failed to create a Skia surface for the exported pixels");
    auto* surface_canvas = surface->getCanvas();
    auto dst_rect = Gfx::to_skia_rect(Gfx::Rect { 0, 0, width, height });

    if (flags & ExportFlags::FlipY) {
        surface_canvas->translate(0, dst_rect.height());
        surface_canvas->scale(1, -1);
    }

    surface_canvas->drawImageRect(
        image.get(),
        dst_rect,
        Gfx::to_skia_sampling_options(Gfx::ScalingMode::NearestNeighbor));
    return {};
}

static bool is_half_float_export_format(ExportFormat format)
{
    switch (format) {
    case ExportFormat::Luminance16F:
    case ExportFormat::LuminanceAlpha16F:
    case ExportFormat::Alpha16F:
    case ExportFormat::Red16F:
    case ExportFormat::RG16F:
    case ExportFormat::RGB16F:
    case ExportFormat::RGBA16F:
        return true;
    default:
        return false;
    }
}

// https://registry.khronos.org/webgl/specs/latest/1.0/#TEXIMAGE2D_HTML
// Next, the source image data is converted to the data type and format specified by the format and type arguments,
// and then transferred to the WebGL implementation.
static ReadonlySpan<size_t> float_components_to_pack(ExportFormat format)
{
    static constexpr Array<size_t, 1> red { 0 };
    static constexpr Array<size_t, 2> rg { 0, 1 };
    static constexpr Array<size_t, 2> luminance_alpha { 0, 3 };
    static constexpr Array<size_t, 1> alpha { 3 };
    static constexpr Array<size_t, 3> rgb { 0, 1, 2 };
    static constexpr Array<size_t, 4> rgba { 0, 1, 2, 3 };
    switch (format) {
    case ExportFormat::Luminance32F:
    case ExportFormat::Red32F:
    case ExportFormat::Luminance16F:
    case ExportFormat::Red16F:
        return red.span();
    case ExportFormat::RG32F:
    case ExportFormat::RG16F:
        return rg.span();
    case ExportFormat::LuminanceAlpha32F:
    case ExportFormat::LuminanceAlpha16F:
        return luminance_alpha.span();
    case ExportFormat::Alpha32F:
    case ExportFormat::Alpha16F:
        return alpha.span();
    case ExportFormat::RGB32F:
    case ExportFormat::RGB16F:
        return rgb.span();
    case ExportFormat::RGBA16F:
        return rgba.span();
    default:
        return {};
    }
}

ErrorOr<BitmapExportResult> export_bitmap_to_byte_buffer(
    Bitmap const& bitmap,
    ColorSpace const& color_space,
    ExportFormat format,
    int flags,
    Optional<int> target_width,
    Optional<int> target_height)
{
    int width = target_width.value_or(bitmap.width());
    int height = target_height.value_or(bitmap.height());

    Checked<size_t> buffer_pitch = width;
    int number_of_bytes = bytes_per_pixel_for_export_format(format);
    buffer_pitch *= number_of_bytes;
    if (buffer_pitch.has_overflow())
        return Error::from_string_literal("Gfx::export_bitmap_to_byte_buffer size overflow");

    if (Checked<size_t>::multiplication_would_overflow(buffer_pitch.value(), height))
        return Error::from_string_literal("Gfx::export_bitmap_to_byte_buffer size overflow");

    auto buffer = TRY(ByteBuffer::create_zeroed(buffer_pitch.value() * height));

    if (width > 0 && height > 0) {
        if (Compositor::RustFFI::compositor_native_pixel_operations_enabled()) {
            Compositor::RustFFI::FfiPixelRows source {
                .bytes = { reinterpret_cast<u8 const*>(bitmap.begin()), bitmap.size_in_bytes() },
                .stride = bitmap.pitch(),
                .size = bitmap.size(),
                .layout = {
                    .rgba = bitmap.format() == BitmapFormat::RGBA8888 || bitmap.format() == BitmapFormat::RGBx8888,
                    .unpremultiplied = bitmap.alpha_type() == AlphaType::Unpremultiplied,
                    .opaque = bitmap.format() == BitmapFormat::RGBx8888 || bitmap.format() == BitmapFormat::BGRx8888,
                },
                .color_space = Compositor::ffi_color_space_of(color_space),
            };
            Compositor::RustFFI::FfiPixelExport request {
                .crop = bitmap.rect(),
                .size = { width, height },
                .format = format,
                .flip_y = (flags & ExportFlags::FlipY) != 0,
                .premultiply = (flags & ExportFlags::PremultiplyAlpha) != 0,
            };
            if (!Compositor::RustFFI::compositor_export_bitmap_pixels(&source, &request, buffer.bytes()))
                return Error::from_string_literal("Could not convert pixels for export");
        } else if (auto components = float_components_to_pack(format); !components.is_empty()) {
            Checked<size_t> rgba_pitch = width;
            rgba_pitch *= 4 * sizeof(float);
            if (rgba_pitch.has_overflow() || Checked<size_t>::multiplication_would_overflow(rgba_pitch.value(), height))
                return Error::from_string_literal("Gfx::export_bitmap_to_byte_buffer size overflow");
            auto rgba_buffer = TRY(ByteBuffer::create_zeroed(rgba_pitch.value() * height));
            TRY(draw_bitmap_into_pixels(bitmap, color_space, SkColorType::kRGBA_F32_SkColorType, flags, width, height, rgba_buffer.data(), rgba_pitch.value()));

            auto packs_half_floats = is_half_float_export_format(format);
            auto* destination = buffer.data();
            for (size_t offset = 0; offset < rgba_buffer.size(); offset += 4 * sizeof(float)) {
                for (auto component : components) {
                    float value;
                    ByteReader::load(rgba_buffer.data() + offset + component * sizeof(float), value);
                    if (packs_half_floats) {
                        ByteReader::store(destination, static_cast<f16>(value));
                        destination += sizeof(f16);
                    } else {
                        ByteReader::store(destination, value);
                        destination += sizeof(float);
                    }
                }
            }
        } else if (format == ExportFormat::RGB888 || format == ExportFormat::RGBA5551 || format == ExportFormat::Luminance8 || format == ExportFormat::LuminanceAlpha88 || format == ExportFormat::Red8 || format == ExportFormat::RG88) {
            // Skia has no color type for 24 bit RGB, for 16 bit RGBA with 1 bit of alpha, for 8-bit red or RG, or for a
            // luminance that's the red channel (its gray color type weighs all three channels), so we draw into 32 bit
            // RGBA and pack that.
            Checked<size_t> rgba_pitch = width;
            rgba_pitch *= 4;
            if (rgba_pitch.has_overflow() || Checked<size_t>::multiplication_would_overflow(rgba_pitch.value(), height))
                return Error::from_string_literal("Gfx::export_bitmap_to_byte_buffer size overflow");
            auto rgba_buffer = TRY(ByteBuffer::create_zeroed(rgba_pitch.value() * height));
            TRY(draw_bitmap_into_pixels(bitmap, color_space, SkColorType::kRGBA_8888_SkColorType, flags, width, height, rgba_buffer.data(), rgba_pitch.value()));

            for (auto y = 0; y < height; y++) {
                auto const* source_row = rgba_buffer.data() + (y * rgba_pitch.value());
                auto* destination_row = buffer.data() + (y * buffer_pitch.value());
                for (auto x = 0; x < width; x++) {
                    auto const* source = source_row + (x * 4ull);
                    switch (format) {
                    case ExportFormat::RGB888:
                        destination_row[(x * 3ull) + 0] = source[0];
                        destination_row[(x * 3ull) + 1] = source[1];
                        destination_row[(x * 3ull) + 2] = source[2];
                        break;
                    case ExportFormat::RGBA5551: {
                        u16 pixel = ((source[0] >> 3) << 11) | ((source[1] >> 3) << 6) | ((source[2] >> 3) << 1) | (source[3] >> 7);
                        ByteReader::store(destination_row + (x * 2ull), pixel);
                        break;
                    }
                    case ExportFormat::Luminance8:
                    case ExportFormat::Red8:
                        destination_row[x] = source[0];
                        break;
                    case ExportFormat::RG88:
                        destination_row[(x * 2ull) + 0] = source[0];
                        destination_row[(x * 2ull) + 1] = source[1];
                        break;
                    case ExportFormat::LuminanceAlpha88:
                        destination_row[(x * 2ull) + 0] = source[0];
                        destination_row[(x * 2ull) + 1] = source[3];
                        break;
                    default:
                        VERIFY_NOT_REACHED();
                    }
                }
            }
        } else {
            TRY(draw_bitmap_into_pixels(bitmap, color_space, export_format_to_skia_color_type(format), flags, width, height, buffer.data(), buffer_pitch.value()));
        }
    } else {
        VERIFY(buffer.is_empty());
    }

    return BitmapExportResult {
        .buffer = move(buffer),
        .width = width,
        .height = height,
    };
}

}
