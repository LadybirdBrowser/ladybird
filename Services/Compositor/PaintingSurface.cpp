/*
 * Copyright (c) 2024-2025, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Optional.h>
#include <Compositor/CompositorCoreRustFFI.h>
#include <Compositor/CompositorState.h>
#include <Compositor/FontSkia.h>
#include <Compositor/PaintingSurface.h>
#include <Compositor/SkiaUtils.h>
#include <LibGfx/Bitmap.h>
#if defined(AK_OS_LINUX) && defined(USE_FONTCONFIG)
#    include <LibGfx/Font/GlobalFontConfig.h>
#endif
#include <LibGfx/SharedImageBuffer.h>

#include <core/SkCanvas.h>
#include <core/SkColorSpace.h>
#include <core/SkImage.h>
#include <core/SkPaint.h>
#include <core/SkRect.h>
#include <core/SkSurface.h>
#include <core/SkSurfaceProps.h>
#include <effects/SkRuntimeEffect.h>
#include <gpu/ganesh/GrBackendSurface.h>
#include <gpu/ganesh/GrDirectContext.h>
#include <gpu/ganesh/SkImageGanesh.h>
#include <gpu/ganesh/SkSurfaceGanesh.h>

#ifdef AK_OS_MACOS
#    include <gpu/ganesh/mtl/GrMtlBackendSurface.h>
#    include <sys/mman.h>
#elif defined(USE_VULKAN_DMABUF_IMAGES)
#    include <LibGfx/VulkanImage.h>
#    include <gpu/ganesh/vk/GrVkBackendSurface.h>
#    include <gpu/ganesh/vk/GrVkTypes.h>
#    include <sys/mman.h>
#elif defined(USE_DIRECTX)
#    include <AK/Windows.h>
#    include <LibGfx/D3DSharedTexture.h>
#    include <gpu/ganesh/d3d/GrD3DBackendSurface.h>
#    include <gpu/ganesh/d3d/GrD3DTypes.h>
#endif

namespace Gfx {

using Compositor::RustFFI::SurfaceAccess;

struct PaintingSurface::Impl {
    AK_ALLOC_WITH_KMALLOC;

    RefPtr<SkiaBackendContext> context;
    sk_sp<SkSurface> surface;
    RefPtr<Bitmap> bitmap;
    ~Impl() { surface = nullptr; }
    bool wraps_shared_image { false };
    RefPtr<Bitmap> flush_bitmap {};
    bool has_discardable_pixels { false };
    ColorSpace color_space {};
    bool lcd { false };

    bool holds_unpremultiplied_pixels { false };
    // The snapshot of the unpremultiplied pixels with its colors multiplied by their alpha, and the ID of the snapshot
    // that it was made from.
    sk_sp<SkImage> premultiplied_snapshot {};
    u32 premultiplied_snapshot_source_id { 0 };
    bool is_drawn_outside_skia { false };
    Optional<GrSurfaceOrigin> origin_of_wrapped_texture {};
    sk_sp<SkImage> image_borrowing_wrapped_texture {};

    sk_sp<SkSurface> wrap_pixels() const;
};

static sk_sp<SkImage> image_with_colors_multiplied_by_alpha(SkImage& image, SkiaBackendContext* context)
{
    static constexpr auto effect_source = R"(
        half4 main(half4 color) {
            return half4(color.rgb * color.a, color.a);
        }
    )";
    static auto effect = SkRuntimeEffect::MakeForColorFilter(SkString(effect_source)).effect;

    auto image_info = image.imageInfo().makeAlphaType(kPremul_SkAlphaType);
    auto surface = context
        ? SkSurfaces::RenderTarget(context->sk_context(), skgpu::Budgeted::kYes, image_info)
        : SkSurfaces::Raster(image_info);
    if (!surface)
        return nullptr;

    SkPaint paint;
    paint.setBlendMode(SkBlendMode::kSrc);
    paint.setColorFilter(effect->makeColorFilter(nullptr));
    surface->getCanvas()->drawImage(&image, 0, 0, SkSamplingOptions {}, &paint);
    return surface->makeImageSnapshot();
}

NonnullRefPtr<PaintingSurface> PaintingSurface::adopt_impl(IntSize size, NonnullOwnPtr<Impl> impl, PixelRange pixel_range)
{
    using namespace Compositor::RustFFI;
    SurfaceDesc desc {
        .size = size,
        .pixel_range = static_cast<Compositor::RustFFI::PixelRange>(pixel_range),
        .gpu_backend_context = impl->context.ptr(),
        .draws_lcd_text = false,
        .pixels = {},
        .byte_length = 0,
    };
    auto& pixels = desc.pixels;
    pixels.color_space = Compositor::ffi_color_space_of(impl->color_space);
    if (auto* bitmap = impl->bitmap.ptr()) {
        auto format = bitmap->format();
        pixels.opaque = !bitmap->has_alpha_channel();
        pixels.rgba = format == BitmapFormat::RGBA8888;
        pixels.unpremultiplied = !pixels.opaque && bitmap->alpha_type() == AlphaType::Unpremultiplied;
        if (!impl->surface && (bitmap->has_alpha_channel() || format == BitmapFormat::BGRx8888)) {
            pixels.data = bitmap->scanline_u8(0);
            pixels.stride = bitmap->pitch();
            desc.byte_length = bitmap->size_in_bytes();
        }
#if defined(AK_OS_LINUX) && defined(USE_FONTCONFIG)
        desc.draws_lcd_text = impl->lcd && Compositor::lcd_subpixel_order() != FontSubpixelOrder::None;
#endif
    } else if (impl->surface) {
        auto const& info = impl->surface->imageInfo();
        desc.draws_lcd_text = impl->surface->props().pixelGeometry() != kUnknown_SkPixelGeometry;
        pixels.opaque = info.alphaType() == kOpaque_SkAlphaType;
        pixels.rgba = info.colorType() == kRGBA_8888_SkColorType;
        pixels.unpremultiplied = info.alphaType() == kUnpremul_SkAlphaType;
    }
    return adopt_ref(const_cast<PaintingSurface&>(*compositor_painting_surface_create(desc, { impl.leak_ptr(), [](void* backing) { delete static_cast<Impl*>(backing); } })));
}

PaintingSurface::Impl& PaintingSurface::impl() const
{
    return *static_cast<Impl*>(Compositor::RustFFI::compositor_painting_surface_backing(this, SurfaceAccess::Inspect));
}

SkSurface& PaintingSurface::host_view(SurfaceAccess access) const
{
    auto& backing = *static_cast<Impl*>(Compositor::RustFFI::compositor_painting_surface_backing(this, access));
    if (!backing.surface && backing.bitmap)
        backing.surface = backing.wrap_pixels();
    VERIFY(backing.surface);
    return *backing.surface;
}

#if defined(AK_OS_MACOS) || defined(USE_VULKAN_DMABUF_IMAGES) || defined(USE_DIRECTX)
static GrSurfaceOrigin origin_to_sk_origin(PaintingSurface::Origin origin)
{
    switch (origin) {
    case PaintingSurface::Origin::BottomLeft:
        return kBottomLeft_GrSurfaceOrigin;
    default:
        VERIFY_NOT_REACHED();
    case PaintingSurface::Origin::TopLeft:
        return kTopLeft_GrSurfaceOrigin;
    }
}
#endif

#ifdef USE_VULKAN_DMABUF_IMAGES
static SkColorType vk_format_to_sk_color_type(VkFormat format)
{
    switch (format) {
    case VK_FORMAT_B8G8R8A8_UNORM:
        return kBGRA_8888_SkColorType;
    // add more as needed
    default:
        VERIFY_NOT_REACHED();
        return kUnknown_SkColorType;
    }
}

static void release_vulkan_image(void* context)
{
    VulkanImage* image = static_cast<VulkanImage*>(context);
    image->unref();
}

NonnullRefPtr<PaintingSurface> PaintingSurface::create_from_vkimage(NonnullRefPtr<SkiaBackendContext> context, NonnullRefPtr<VulkanImage> vulkan_image, Origin origin, TextAntialiasing text_antialiasing)
{
    IntSize size(vulkan_image->info.extent.width, vulkan_image->info.extent.height);
    GrVkImageInfo info = {
        .fImage = vulkan_image->image,
        .fAlloc = {}, // we're managing the memory ourselves
        .fImageTiling = vulkan_image->info.tiling,
        .fImageLayout = vulkan_image->info.layout,
        .fFormat = vulkan_image->info.format,
        .fImageUsageFlags = vulkan_image->info.usage,
        .fSampleCount = 1,
        .fLevelCount = 1,
        .fCurrentQueueFamily = VK_QUEUE_FAMILY_IGNORED,
        .fProtected = skgpu::Protected::kNo,
        .fYcbcrConversionInfo = {},
        .fSharingMode = vulkan_image->info.sharing_mode,
    };
    GrBackendRenderTarget rt = GrBackendRenderTargets::MakeVk(size.width(), size.height(), info);
    // Note, we're implicitly giving Skia a reference to vulkan_image. It will eventually be released by the callback function.
    vulkan_image->ref();
    auto properties = Compositor::skia_text_surface_properties(SkSurfaceProps::kDefault_Flag, text_antialiasing == TextAntialiasing::LCD);
    sk_sp<SkSurface> surface = SkSurfaces::WrapBackendRenderTarget(context->sk_context(), rt, origin_to_sk_origin(origin), vk_format_to_sk_color_type(vulkan_image->info.format),
        SkColorSpace::MakeSRGB(), &properties, release_vulkan_image, vulkan_image.ptr());
    return adopt_impl(size, make<Impl>(context, surface, nullptr, true));
}
#endif

#if defined(USE_VULKAN_DMABUF_IMAGES) || defined(AK_OS_MACOS)
ErrorOr<NonnullRefPtr<PaintingSurface>> PaintingSurface::create_with_discardable_pixels(IntSize size, TextAntialiasing text_antialiasing)
{
    auto pitch = Bitmap::minimum_pitch(size.width(), BitmapFormat::BGRA8888);
    auto data_size = Bitmap::size_in_bytes(pitch, size.height());
    // NB: The pages of an anonymous mapping take no memory until they are written.
    auto* data = ::mmap(nullptr, data_size, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (data == MAP_FAILED)
        return Error::from_errno(errno);
    auto bitmap = Bitmap::create_wrapper(BitmapFormat::BGRA8888, AlphaType::Premultiplied, size, pitch, data, [data, data_size] {
        VERIFY(::munmap(data, data_size) == 0);
    });
    if (bitmap.is_error()) {
        VERIFY(::munmap(data, data_size) == 0);
        return bitmap.release_error();
    }
    auto surface = wrap_bitmap(*bitmap.value(), text_antialiasing);
    surface->impl().has_discardable_pixels = true;
    return surface;
}
#endif

#ifdef USE_DIRECTX
static void release_d3d_texture(void* context)
{
    auto* texture = static_cast<D3DSharedTexture*>(context);
    texture->unref();
}

ErrorOr<NonnullRefPtr<PaintingSurface>> PaintingSurface::create_from_d3d_texture_also_drawn_from(NonnullRefPtr<SkiaBackendContext> context, NonnullRefPtr<D3DSharedTexture> texture, Origin origin)
{
    auto size = texture->size();
    GrD3DTextureResourceInfo info(nullptr, nullptr, D3D12_RESOURCE_STATE_COMMON, DXGI_FORMAT_R8G8B8A8_UNORM,
        /* sampleCount */ 1, /* levelCount */ 1, /* sampleQualityLevel */ 0);
    // NOTE: The positional resource argument of GrD3DTextureResourceInfo would adopt our reference, so attach it with retain() instead.
    info.fResource.retain(texture->resource());
    auto backend_texture = GrBackendTextures::MakeD3D(size.width(), size.height(), info);
    // Note, we're implicitly giving Skia a reference to the texture. It will eventually be released by the callback function,
    // which is guaranteed to be invoked even if wrapping fails.
    texture->ref();
    sk_sp<SkSurface> surface = SkSurfaces::WrapBackendTexture(context->sk_context(), backend_texture, origin_to_sk_origin(origin),
        /* sampleCnt */ 1, kRGBA_8888_SkColorType, SkColorSpace::MakeSRGB(), nullptr, release_d3d_texture, texture.ptr());
    if (!surface)
        return Error::from_string_literal("Failed to wrap shared Direct3D texture in a Skia surface");
    auto impl = make<Impl>(context, surface, nullptr, true);
    impl->origin_of_wrapped_texture = origin_to_sk_origin(origin);
    return adopt_impl(size, move(impl));
}

ErrorOr<NonnullRefPtr<PaintingSurface>> PaintingSurface::create_over_swap_chain_buffer(NonnullRefPtr<SkiaBackendContext> context, void* buffer, IntSize size)
{
    GrD3DTextureResourceInfo info(nullptr, nullptr, D3D12_RESOURCE_STATE_PRESENT, DXGI_FORMAT_R8G8B8A8_UNORM,
        /* sampleCount */ 1, /* levelCount */ 1, /* sampleQualityLevel */ 0);
    // NOTE: The positional resource argument of GrD3DTextureResourceInfo would adopt our reference, so attach it with retain() instead.
    info.fResource.retain(static_cast<ID3D12Resource*>(buffer));
    auto render_target = GrBackendRenderTargets::MakeD3D(size.width(), size.height(), info);
    sk_sp<SkSurface> surface = SkSurfaces::WrapBackendRenderTarget(context->sk_context(), render_target, kTopLeft_GrSurfaceOrigin,
        kRGBA_8888_SkColorType, SkColorSpace::MakeSRGB(), nullptr);
    if (!surface)
        return Error::from_string_literal("Failed to wrap a buffer of a swap chain in a Skia surface");
    return adopt_impl(size, make<Impl>(context, surface, nullptr, false));
}

void PaintingSurface::flush_for_presentation()
{
    auto& context = *impl().context->sk_context();
    context.flush(impl().surface.get(), SkSurfaces::BackendSurfaceAccess::kPresent, GrFlushInfo {});
    context.submit(GrSyncCpu::kNo);
}
#endif

// The Skia color space of pixels in the color space, where sRGB is explicit.
static sk_sp<SkColorSpace> skia_color_space_of_pixels(ColorSpace const& color_space)
{
    if (auto skia_color_space = to_skia_color_space(color_space))
        return skia_color_space;
    return SkColorSpace::MakeSRGB();
}

ErrorOr<NonnullRefPtr<PaintingSurface>> PaintingSurface::try_create_with_size(IntSize size, BitmapFormat color_type, AlphaType alpha_type, RefPtr<SkiaBackendContext> context, ColorSpace const& color_space, TextAntialiasing text_antialiasing, PixelRange pixel_range, HostView view)
{
    if (context) {
        auto sk_color_type = pixel_range == PixelRange::Extended ? kRGBA_F16_SkColorType : to_skia_color_type(color_type);
        auto image_info = SkImageInfo::Make(size.width(), size.height(), sk_color_type, to_skia_alpha_type(color_type, alpha_type), skia_color_space_of_pixels(color_space));
        // NB: Dynamic MSAA lets Skia render complex antialiased paths on the GPU instead of
        //     rasterizing coverage masks on the CPU and uploading them as textures.
        auto properties = Compositor::skia_text_surface_properties(SkSurfaceProps::kDynamicMSAA_Flag, text_antialiasing == TextAntialiasing::LCD);
        auto surface = SkSurfaces::RenderTarget(context->sk_context(), skgpu::Budgeted::kNo, image_info, 0, &properties);
        if (surface) {
            auto impl = make<Impl>(context, surface, nullptr);
            impl->color_space = color_space;
            return adopt_impl(size, move(impl), pixel_range);
        }
    }

    if (pixel_range == PixelRange::Extended)
        return Error::from_string_literal("An extended-range painting surface requires GPU storage");
    if (context)
        dbgln("Unable to create GPU surface for size {}x{}, falling back to CPU", size.width(), size.height());

    auto impl = make<Impl>(nullptr, nullptr, TRY(Bitmap::create(color_type, alpha_type, size)));
    impl->color_space = color_space;
    impl->lcd = text_antialiasing == TextAntialiasing::LCD;
    if (view == HostView::Immediate && !(impl->surface = impl->wrap_pixels()))
        return Error::from_string_literal("Unable to create a surface for the bitmap");
    return adopt_impl(size, move(impl));
}

static SkImageInfo bitmap_image_info(Bitmap const& bitmap, ColorSpace const& color_space)
{
    return SkImageInfo::Make(bitmap.width(), bitmap.height(), to_skia_color_type(bitmap.format()),
        to_skia_alpha_type(bitmap.format(), bitmap.alpha_type()), skia_color_space_of_pixels(color_space));
}

sk_sp<SkSurface> PaintingSurface::Impl::wrap_pixels() const
{
    auto properties = Compositor::skia_text_surface_properties(SkSurfaceProps::kDefault_Flag, lcd);
    return SkSurfaces::WrapPixels(bitmap_image_info(*bitmap, color_space), bitmap->begin(), bitmap->pitch(), &properties);
}

NonnullRefPtr<PaintingSurface> PaintingSurface::wrap_bitmap(Bitmap& bitmap, TextAntialiasing text_antialiasing)
{
    auto impl = make<Impl>(nullptr, nullptr, bitmap);
    impl->lcd = text_antialiasing == TextAntialiasing::LCD;
    return adopt_impl(bitmap.size(), move(impl));
}

#ifdef AK_OS_MACOS
ErrorOr<NonnullRefPtr<PaintingSurface>> PaintingSurface::create_from_shared_image_buffer(SharedImageBuffer& shared_image_buffer, NonnullRefPtr<SkiaBackendContext> context, Origin origin)
{
    auto const& iosurface_handle = shared_image_buffer.iosurface_handle();
    bool extended_range = shared_image_buffer.pixel_range() == PixelRange::Extended;
    auto texture_format = extended_range ? MetalTextureFormat::RGBA16Float : MetalTextureFormat::BGRA8;
    auto metal_texture = context->metal_context().create_texture_from_iosurface(iosurface_handle, texture_format, 0);
    if (!metal_texture)
        return Error::from_string_literal("Unable to create a Metal texture from an IOSurface");
    IntSize const size { metal_texture->width(), metal_texture->height() };
    auto color_type = extended_range ? kRGBA_F16_SkColorType : kBGRA_8888_SkColorType;
    GrMtlTextureInfo mtl_info;
    mtl_info.fTexture = sk_ret_cfp(metal_texture->texture());
    auto backend_render_target = GrBackendRenderTargets::MakeMtl(metal_texture->width(), metal_texture->height(), mtl_info);
    auto surface = SkSurfaces::WrapBackendRenderTarget(context->sk_context(), backend_render_target, origin_to_sk_origin(origin), color_type, SkColorSpace::MakeSRGB(), nullptr);
    if (!surface)
        return Error::from_string_literal("Unable to use an IOSurface as a Skia render target");
    return adopt_impl(size, make<Impl>(context, surface, nullptr, true), shared_image_buffer.pixel_range());
}
#endif

PixelRange PaintingSurface::pixel_range() const
{
    return static_cast<PixelRange>(Compositor::RustFFI::compositor_painting_surface_description(this)->pixel_range);
}

Optional<bool> PaintingSurface::read_native_pixels(Bitmap& bitmap, IntPoint source_position, ColorSpace const& color_space) const
{
    if (!Compositor::RustFFI::compositor_native_pixel_operations_enabled())
        return {};
    auto region = IntRect { source_position, bitmap.size() }.intersected(rect());
    if (region.is_empty())
        return true;
    auto const offset = static_cast<size_t>(region.y() - source_position.y()) * bitmap.pitch()
        + static_cast<size_t>(region.x() - source_position.x()) * sizeof(RawPixel);
    auto output = Bytes { reinterpret_cast<u8*>(bitmap.begin()), bitmap.size_in_bytes() }.slice(offset);
    return Compositor::RustFFI::compositor_read_surface_pixels(this, region, output, bitmap.pitch(),
        {
            .rgba = bitmap.format() == BitmapFormat::RGBA8888 || bitmap.format() == BitmapFormat::RGBx8888,
            .unpremultiplied = bitmap.alpha_type() == AlphaType::Unpremultiplied,
            .opaque = bitmap.format() == BitmapFormat::RGBx8888 || bitmap.format() == BitmapFormat::BGRx8888,
        },
        Compositor::ffi_color_space_of(color_space));
}

bool PaintingSurface::read_pixels(Bitmap& bitmap, IntPoint source_position, ColorSpace const& color_space) const
{
    if (auto result = read_native_pixels(bitmap, source_position, color_space); result.has_value())
        return *result;
    read_host_pixels(bitmap, source_position, color_space);
    return true;
}

void PaintingSurface::read_host_pixels(Bitmap& bitmap, IntPoint source_position, ColorSpace const& color_space) const
{
    SkPixmap const pixmap(bitmap_image_info(bitmap, color_space), bitmap.begin(), bitmap.pitch());

    auto& surface = host_view(SurfaceAccess::Read);
    if (impl().holds_unpremultiplied_pixels) {
        // NB: The surface hands out its pixels as they are when asked for premultiplied ones in its own color space.
        //     Told that they are unpremultiplied, Skia converts them to what the bitmap asks for.
        if (bitmap.width() <= 0 || bitmap.height() <= 0)
            return;
        auto surface_pixels_info = surface.imageInfo().makeWH(bitmap.width(), bitmap.height());
        auto surface_pixels = ByteBuffer::create_uninitialized(surface_pixels_info.computeMinByteSize());
        if (surface_pixels.is_error())
            return;
        SkPixmap const surface_pixmap(surface_pixels_info, surface_pixels.value().data(), surface_pixels_info.minRowBytes());
        if (!surface.readPixels(surface_pixmap, source_position.x(), source_position.y()))
            return;
        SkPixmap const unpremultiplied_pixmap(surface_pixels_info.makeAlphaType(kUnpremul_SkAlphaType), surface_pixels.value().data(), surface_pixels_info.minRowBytes());
        unpremultiplied_pixmap.readPixels(pixmap);
        return;
    }

    auto surface_color_space = surface.imageInfo().refColorSpace();
    if (SkColorSpace::Equals(surface_color_space.get(), pixmap.info().colorSpace())) {
        surface.readPixels(pixmap, source_position.x(), source_position.y());
        return;
    }

    // NB: Drawing clamps each premultiplied component to [0, 1], but not to the alpha, so a translucent color that a
    //     draw converted from a wider gamut can have more color than its alpha allows. The pixels are unpremultiplied
    //     in the color space of the surface first, and clamped to its gamut, which holds the color that they show, so
    //     that the conversion to the other color space starts from that. They are unpremultiplied to floats, which
    //     loses no precision before the conversion, a strip of rows at a time, so that a large readback needs no
    //     large buffer of floats.
    if (bitmap.width() <= 0 || bitmap.height() <= 0)
        return;
    static constexpr int max_strip_pixel_count = 1024 * 1024;
    auto strip_height = clamp(max_strip_pixel_count / bitmap.width(), 1, bitmap.height());
    auto strip_info = SkImageInfo::Make(bitmap.width(), strip_height, kRGBA_F32_SkColorType, kUnpremul_SkAlphaType, surface_color_space);
    auto strip_pixels = ByteBuffer::create_uninitialized(strip_info.computeMinByteSize());
    if (strip_pixels.is_error())
        return;
    for (int y = 0; y < bitmap.height(); y += strip_height) {
        auto rows = min(strip_height, bitmap.height() - y);
        SkPixmap const unpremultiplied_pixmap(strip_info.makeWH(bitmap.width(), rows), strip_pixels.value().data(), strip_info.minRowBytes());
        if (!surface.readPixels(unpremultiplied_pixmap, source_position.x(), source_position.y() + y))
            return;
        auto components = Span<float> { reinterpret_cast<float*>(strip_pixels.value().data()), unpremultiplied_pixmap.computeByteSize() / sizeof(float) };
        for (auto& component : components)
            component = clamp(component, 0.0f, 1.0f);
        SkPixmap destination_rows;
        if (!pixmap.extractSubset(&destination_rows, SkIRect::MakeXYWH(0, y, bitmap.width(), rows)))
            return;
        unpremultiplied_pixmap.readPixels(destination_rows);
    }
}

void PaintingSurface::write_host_pixels(Bitmap const& bitmap, IntPoint destination_position, ColorSpace const& color_space)
{
    SkPixmap const pixmap(bitmap_image_info(bitmap, color_space), bitmap.begin(), bitmap.pitch());
    host_view(SurfaceAccess::Write).writePixels(pixmap, destination_position.x(), destination_position.y());
}

void PaintingSurface::copy_from_surface(PaintingSurface& source)
{
    if (Compositor::RustFFI::compositor_painting_surface_copy_on_gpu(this, &source))
        return;

    source.flush();

    // OPTIMIZATION: Pixels in memory are written straight into this surface, which for a surface on the GPU is one
    //               upload. A snapshot of them would copy them first, and the GPU would upload the copy into a texture
    //               of its own before drawing it here.
    auto& source_view = source.host_view(SurfaceAccess::Read);
    SkPixmap source_pixels;
    if (!source.impl().holds_unpremultiplied_pixels && source.size() == size() && source_view.peekPixels(&source_pixels)) {
        host_view(SurfaceAccess::Write).writePixels(source_pixels, 0, 0);
        return;
    }

    auto image = source.host_image_snapshot();
    if (!image)
        return;

    SkPaint paint;
    paint.setBlendMode(SkBlendMode::kSrc);
    host_canvas().drawImageRect(
        image.get(),
        SkRect::MakeIWH(image->width(), image->height()),
        SkRect::MakeIWH(size().width(), size().height()),
        SkSamplingOptions {},
        &paint,
        SkCanvas::kStrict_SrcRectConstraint);
}

IntSize PaintingSurface::size() const
{
    return Compositor::RustFFI::compositor_painting_surface_description(this)->size;
}

IntRect PaintingSurface::rect() const
{
    return { {}, size() };
}

SkCanvas& PaintingSurface::host_canvas() const
{
    return *host_view(SurfaceAccess::Write).getCanvas();
}

void PaintingSurface::notify_content_will_change()
{
    auto& surface_impl = impl();
    surface_impl.image_borrowing_wrapped_texture = nullptr;
    host_view(SurfaceAccess::Write).notifyContentWillChange(surface_impl.is_drawn_outside_skia ? SkSurface::kRetain_ContentChangeMode : SkSurface::kDiscard_ContentChangeMode);
}

static sk_sp<SkImage> image_borrowing_texture_of(SkSurface& surface, GrSurfaceOrigin origin)
{
    auto texture = SkSurfaces::GetBackendTexture(&surface, SkSurfaces::BackendHandleAccess::kFlushRead);
    if (!texture.isValid())
        return nullptr;
    auto image_info = surface.imageInfo();
    return SkImages::BorrowTextureFrom(surface.recordingContext(), texture, origin, image_info.colorType(), image_info.alphaType(), image_info.refColorSpace());
}

sk_sp<SkImage> PaintingSurface::host_image_snapshot() const
{
    auto& surface_impl = impl();
    if (surface_impl.is_drawn_outside_skia && surface_impl.origin_of_wrapped_texture.has_value() && !surface_impl.image_borrowing_wrapped_texture)
        surface_impl.image_borrowing_wrapped_texture = image_borrowing_texture_of(*surface_impl.surface, *surface_impl.origin_of_wrapped_texture);
    auto snapshot = surface_impl.image_borrowing_wrapped_texture ? surface_impl.image_borrowing_wrapped_texture : host_view(SurfaceAccess::Read).makeImageSnapshot();
    if (!surface_impl.holds_unpremultiplied_pixels || !snapshot)
        return snapshot;

    // OPTIMIZATION: Skia hands out the same snapshot until the content of the surface changes, so the premultiplied
    //               image made from it stays good for as long.
    if (!surface_impl.premultiplied_snapshot || surface_impl.premultiplied_snapshot_source_id != snapshot->uniqueID()) {
        surface_impl.premultiplied_snapshot = image_with_colors_multiplied_by_alpha(*snapshot, surface_impl.context);
        surface_impl.premultiplied_snapshot_source_id = snapshot->uniqueID();
    }
    return surface_impl.premultiplied_snapshot;
}

bool PaintingSurface::draw_into(SkCanvas& canvas, IntRect const& source_rect, IntRect const& target_rect, bool filtered, SkPaint const& paint) const
{
    auto const& surface_impl = impl();
    auto& surface = host_view(SurfaceAccess::Read);
    auto src = to_skia_rect(source_rect);
    auto dst = to_skia_rect(target_rect);
    auto const& matrix = canvas.getTotalMatrix();
    bool can_draw_at_offset = !filtered && source_rect.size() == target_rect.size() && matrix.isTranslate();

    // Let Skia sample the surface's texture directly when possible. This avoids keeping a backup copy of a
    // wrapped texture for a snapshot and lets Skia order the read before any subsequent writes.
    bool can_draw_surface = surface.recordingContext()
        && !surface_impl.is_drawn_outside_skia
        && !surface_impl.holds_unpremultiplied_pixels
        && canvas.recordingContext() == surface.recordingContext()
        && canvas.getSurface() != &surface;
    if (can_draw_surface && can_draw_at_offset && SkScalarIsInt(matrix.getTranslateX()) && SkScalarIsInt(matrix.getTranslateY())) {
        SkAutoCanvasRestore restore { &canvas, true };
        canvas.clipRect(dst);
        surface.draw(&canvas, dst.x() - src.x(), dst.y() - src.y(), {}, &paint);
        return true;
    }

    auto image = host_image_snapshot();
    if (!image)
        return false;
    if (filtered) {
        SkCanvas::ImageSetEntry tile(image, src, dst, 1.0f, SkCanvas::kNone_QuadAAFlags);
        canvas.experimental_DrawEdgeAAImageSet(&tile, 1, nullptr, nullptr, SkSamplingOptions { SkFilterMode::kLinear }, &paint, SkCanvas::kFast_SrcRectConstraint);
    } else if (can_draw_at_offset && !image->isTextureBacked()) {
        // On the CPU, drawing the whole image clipped to the target rect lets Skia copy the pixels instead of
        // sampling them one by one through a shader when the source rect starts inside the tile's border.
        SkAutoCanvasRestore restore { &canvas, true };
        canvas.clipRect(dst);
        canvas.drawImage(image, dst.x() - src.x(), dst.y() - src.y(), {}, &paint);
    } else {
        canvas.drawImageRect(image, src, dst, {}, &paint, SkCanvas::kStrict_SrcRectConstraint);
    }
    return true;
}

void PaintingSurface::set_holds_unpremultiplied_pixels()
{
    impl().holds_unpremultiplied_pixels = true;
}

void PaintingSurface::set_is_drawn_outside_skia()
{
    impl().is_drawn_outside_skia = true;
}

bool PaintingSurface::lend_backing_pixels(Compositor::RustFFI::FfiSurfacePixels& pixels, bool will_write) const
{
    if (pixels.bitmap_only) {
        auto* bitmap = impl().bitmap.ptr();
        if (!bitmap)
            return false;
        pixels.data = bitmap->scanline_u8(0);
        pixels.stride = bitmap->pitch();
        return true;
    }
    auto* view = impl().surface.get();
    if (!view)
        return false;
    auto& surface = *view;
    auto const& info = surface.imageInfo();
    if ((info.colorType() != kBGRA_8888_SkColorType && info.colorType() != kRGBA_8888_SkColorType)
        || (info.alphaType() != kOpaque_SkAlphaType && info.alphaType() != kPremul_SkAlphaType && info.alphaType() != kUnpremul_SkAlphaType))
        return false;
    if (will_write)
        surface.notifyContentWillChange(SkSurface::kRetain_ContentChangeMode);
    SkPixmap pixmap;
    if (!surface.peekPixels(&pixmap))
        return false;
    pixels.stride = pixmap.rowBytes();
    pixels.data = static_cast<u8*>(pixmap.writable_addr());
    return true;
}

bool PaintingSurface::discard_pixels()
{
    auto& impl = this->impl();
    if (!impl.has_discardable_pixels)
        return false;
#if defined(USE_VULKAN_DMABUF_IMAGES) || defined(AK_OS_MACOS)
    // Where a snapshot shares the pixels, the surface draws into a copy and the pixels stay with the snapshot.
    if (impl.surface) {
        impl.surface->notifyContentWillChange(SkSurface::kDiscard_ContentChangeMode);
        SkPixmap pixels;
        if (!impl.surface->peekPixels(&pixels) || pixels.addr() != impl.bitmap->begin())
            return false;
    }
#    ifdef AK_OS_MACOS
    // NB: macOS keeps the pages that MADV_DONTNEED names, so a new private anonymous mapping takes the place of the old
    // one. Its pages read as zeros, and take no memory until written.
    auto discarded = ::mmap(impl.bitmap->begin(), impl.bitmap->size_in_bytes(), PROT_READ | PROT_WRITE, MAP_FIXED | MAP_PRIVATE | MAP_ANONYMOUS, -1, 0) != MAP_FAILED;
#    else
    // NB: The pages of a private anonymous mapping read as zeros after this, and take no memory until written again.
    auto discarded = madvise(impl.bitmap->begin(), impl.bitmap->size_in_bytes(), MADV_DONTNEED) == 0;
#    endif
    if (!discarded) {
        dbgln("Compositor: Unable to discard the pixels of a surface: {}", Error::from_errno(errno));
        return false;
    }
    return true;
#else
    return false;
#endif
}

RefPtr<SkiaBackendContext> PaintingSurface::skia_backend_context() const
{
    return impl().context;
}

bool PaintingSurface::wraps_shared_image() const
{
    return impl().wraps_shared_image;
}

void PaintingSurface::adopt_shared_buffer(NonnullOwnPtr<SharedImageBuffer> buffer)
{
#ifdef AK_OS_MACOS
    auto is_in_use = [](void* buffer) { return static_cast<SharedImageBuffer const*>(buffer)->iosurface_handle().is_in_use(); };
#else
    auto is_in_use = [](void*) { return false; };
#endif
    Compositor::RustFFI::compositor_painting_surface_adopt_shared_buffer(this,
        { buffer.leak_ptr(), [](void* buffer) { delete static_cast<SharedImageBuffer*>(buffer); } }, is_in_use);
}

void PaintingSurface::copy_to_bitmap_on_flush(Bitmap& bitmap)
{
    impl().flush_bitmap = bitmap;
}

void PaintingSurface::flush()
{
    if (auto& bitmap = impl().flush_bitmap)
        read_pixels(*bitmap);
}

void PaintingSurface::flush_and_submit()
{
    if (auto context = skia_backend_context())
        context->flush_and_submit(*this);
    flush();
}

void PaintingSurface::flush_and_submit_async(Function<void()>&& did_finish)
{
    if (auto context = skia_backend_context())
        context->flush_and_submit_async(*this, move(did_finish));
    else
        did_finish();
    flush();
}

void PaintingSurface::ref() const
{
    Compositor::RustFFI::compositor_painting_surface_retain(this);
}

void PaintingSurface::unref() const
{
    Compositor::RustFFI::compositor_painting_surface_release(this);
}

}
