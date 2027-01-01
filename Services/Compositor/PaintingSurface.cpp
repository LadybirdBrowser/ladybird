/*
 * Copyright (c) 2024-2025, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Optional.h>
#include <Compositor/CompositorCoreRustFFI.h>
#include <Compositor/FontSkia.h>
#include <Compositor/PaintingSurface.h>
#include <Compositor/SkiaUtils.h>
#include <LibGfx/Bitmap.h>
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
#elif defined(USE_VULKAN_DMABUF_IMAGES)
#    include <LibGfx/VulkanImage.h>
#    include <gpu/ganesh/vk/GrVkBackendSurface.h>
#    include <gpu/ganesh/vk/GrVkTypes.h>
#elif defined(USE_DIRECTX)
#    include <AK/Windows.h>
#    include <LibGfx/D3DSharedTexture.h>
#    include <gpu/ganesh/d3d/GrD3DBackendSurface.h>
#    include <gpu/ganesh/d3d/GrD3DTypes.h>
#endif

namespace Gfx {

struct PaintingSurface::Impl {
    AK_ALLOC_WITH_KMALLOC;

    RefPtr<SkiaBackendContext> context;
    sk_sp<SkSurface> surface;
    RefPtr<Bitmap> bitmap;
    bool wraps_shared_image { false };
    Function<void(PaintingSurface&)> on_flush {};
    PixelRange pixel_range { PixelRange::Standard };
    bool holds_unpremultiplied_pixels { false };
    // The snapshot of the unpremultiplied pixels with its colors multiplied by their alpha, and the ID of the snapshot
    // that it was made from.
    sk_sp<SkImage> premultiplied_snapshot {};
    u32 premultiplied_snapshot_source_id { 0 };
    bool is_drawn_outside_skia { false };
    Optional<GrSurfaceOrigin> origin_of_wrapped_texture {};
    sk_sp<SkImage> image_borrowing_wrapped_texture {};
#ifdef AK_OS_MACOS
    Optional<Core::IOSurfaceHandle> cpu_iosurface {};
    bool iosurface_write_lock_attempted { false };
    bool iosurface_write_locked { false };

    void finish_iosurface_writes()
    {
        iosurface_write_lock_attempted = false;
        if (exchange(iosurface_write_locked, false))
            cpu_iosurface->unlock_after_writing();
    }
#endif

    SkSurface& surface_for_writing()
    {
#ifdef AK_OS_MACOS
        // A frame whose lock fails is still painted, just without the lock, rather than crashing the compositor.
        if (cpu_iosurface.has_value() && !exchange(iosurface_write_lock_attempted, true)) {
            iosurface_write_locked = cpu_iosurface->lock_for_writing();
            static bool logged_lock_failure = false;
            if (!iosurface_write_locked && !exchange(logged_lock_failure, true))
                dbgln("Unable to lock a backing store's IOSurface for writing, painting it unlocked");
        }
#endif
        return *surface;
    }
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

void PaintingSurface::destroy_impl(void* impl)
{
    auto* surface_impl = static_cast<PaintingSurface::Impl*>(impl);
    // NB: The surface may draw into the pixels of the bitmap, so it goes first.
    surface_impl->surface = nullptr;
#ifdef AK_OS_MACOS
    surface_impl->finish_iosurface_writes();
#endif
    delete surface_impl;
}

NonnullRefPtr<PaintingSurface> PaintingSurface::adopt_impl(IntSize size, NonnullOwnPtr<Impl> impl)
{
    auto const* gpu_backend_context = impl->context.ptr();
    auto pixel_range = static_cast<Compositor::RustFFI::PixelRange>(impl->pixel_range);
    return adopt_ref(const_cast<PaintingSurface&>(*Compositor::RustFFI::compositor_painting_surface_create(size, gpu_backend_context, pixel_range, impl.leak_ptr(), destroy_impl)));
}

PaintingSurface::Impl& PaintingSurface::impl() const
{
    return *static_cast<Impl*>(Compositor::RustFFI::compositor_painting_surface_skia_surface(this));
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

ErrorOr<NonnullRefPtr<PaintingSurface>> PaintingSurface::create_from_vkimage(NonnullRefPtr<SkiaBackendContext> context, NonnullRefPtr<VulkanImage> vulkan_image, Origin origin, TextAntialiasing text_antialiasing)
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
    if (!surface)
        return Error::from_string_literal("Unable to use a Vulkan image as a Skia render target");
    return adopt_impl(size, make<Impl>(context, surface, nullptr, true));
}
#endif

#ifdef USE_DIRECTX
static void release_d3d_texture(void* context)
{
    auto* texture = static_cast<D3DSharedTexture*>(context);
    texture->unref();
}

ErrorOr<NonnullRefPtr<PaintingSurface>> PaintingSurface::create_from_d3d_texture_also_drawn_from(NonnullRefPtr<SkiaBackendContext> context, NonnullRefPtr<D3DSharedTexture> texture, Origin origin, TextAntialiasing text_antialiasing)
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
    auto properties = Compositor::skia_text_surface_properties(SkSurfaceProps::kDefault_Flag, text_antialiasing == TextAntialiasing::LCD);
    sk_sp<SkSurface> surface = SkSurfaces::WrapBackendTexture(context->sk_context(), backend_texture, origin_to_sk_origin(origin),
        /* sampleCnt */ 1, kRGBA_8888_SkColorType, SkColorSpace::MakeSRGB(), &properties, release_d3d_texture, texture.ptr());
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
    impl().context->submit(GrSyncCpu::kNo);
}
#endif

// The Skia color space of pixels in the color space, where sRGB is explicit.
static sk_sp<SkColorSpace> skia_color_space_of_pixels(ColorSpace const& color_space)
{
    if (auto skia_color_space = to_skia_color_space(color_space))
        return skia_color_space;
    return SkColorSpace::MakeSRGB();
}

NonnullRefPtr<PaintingSurface> PaintingSurface::create_with_size(IntSize size, BitmapFormat color_type, AlphaType alpha_type, RefPtr<SkiaBackendContext> context, ColorSpace const& color_space, TextAntialiasing text_antialiasing)
{
    return MUST(try_create_with_size(size, color_type, alpha_type, move(context), color_space, text_antialiasing));
}

ErrorOr<NonnullRefPtr<PaintingSurface>> PaintingSurface::try_create_with_size(IntSize size, BitmapFormat color_type, AlphaType alpha_type, RefPtr<SkiaBackendContext> context, ColorSpace const& color_space, TextAntialiasing text_antialiasing, PixelRange pixel_range)
{
    auto sk_color_type = pixel_range == PixelRange::Extended ? kRGBA_F16_SkColorType : to_skia_color_type(color_type);
    auto sk_alpha_type = to_skia_alpha_type(color_type, alpha_type);
    auto image_info = SkImageInfo::Make(size.width(), size.height(), sk_color_type, sk_alpha_type, skia_color_space_of_pixels(color_space));

    if (context) {
        // NB: Dynamic MSAA lets Skia render complex antialiased paths on the GPU instead of
        //     rasterizing coverage masks on the CPU and uploading them as textures.
        auto properties = Compositor::skia_text_surface_properties(SkSurfaceProps::kDynamicMSAA_Flag, text_antialiasing == TextAntialiasing::LCD);
        auto surface = SkSurfaces::RenderTarget(context->sk_context(), skgpu::Budgeted::kNo, image_info, 0, &properties);
        if (surface) {
            auto impl = make<Impl>(context, surface, nullptr);
            impl->pixel_range = pixel_range;
            return adopt_impl(size, move(impl));
        }
    }

    if (pixel_range == PixelRange::Extended)
        return Error::from_string_literal("An extended-range painting surface requires GPU storage");
    if (context) {
        dbgln("Unable to create GPU surface for size {}x{}, falling back to CPU", size.width(), size.height());
        context = nullptr;
    }

    auto bitmap = TRY(Bitmap::create(color_type, alpha_type, size));
    auto properties = Compositor::skia_text_surface_properties(SkSurfaceProps::kDefault_Flag, text_antialiasing == TextAntialiasing::LCD);
    auto surface = SkSurfaces::WrapPixels(image_info, bitmap->begin(), bitmap->pitch(), &properties);
    if (!surface)
        return Error::from_string_literal("Unable to create a surface for the bitmap");
    return adopt_impl(size, make<Impl>(context, surface, bitmap));
}

NonnullRefPtr<PaintingSurface> PaintingSurface::wrap_bitmap(Bitmap& bitmap, TextAntialiasing text_antialiasing)
{
    auto color_type = to_skia_color_type(bitmap.format());
    auto alpha_type = to_skia_alpha_type(bitmap.format(), bitmap.alpha_type());
    auto size = bitmap.size();
    auto image_info = SkImageInfo::Make(bitmap.width(), bitmap.height(), color_type, alpha_type, SkColorSpace::MakeSRGB());
    auto properties = Compositor::skia_text_surface_properties(SkSurfaceProps::kDefault_Flag, text_antialiasing == TextAntialiasing::LCD);
    auto surface = SkSurfaces::WrapPixels(image_info, bitmap.begin(), bitmap.pitch(), &properties);
    return adopt_impl(size, make<Impl>(RefPtr<SkiaBackendContext> {}, surface, bitmap));
}

#ifdef AK_OS_MACOS
NonnullRefPtr<PaintingSurface> PaintingSurface::wrap_iosurface_bitmap(SharedImageBuffer const& buffer, TextAntialiasing text_antialiasing)
{
    auto surface = wrap_bitmap(*buffer.bitmap(), text_antialiasing);
    surface->impl().cpu_iosurface = Core::IOSurfaceHandle::from_ref(buffer.iosurface_handle().core_foundation_pointer());
    return surface;
}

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
    auto impl = make<Impl>(context, surface, nullptr, true);
    impl->pixel_range = shared_image_buffer.pixel_range();
    return adopt_impl(size, move(impl));
}
#endif

PixelRange PaintingSurface::pixel_range() const
{
    return impl().pixel_range;
}

void PaintingSurface::read_into_bitmap(Bitmap& bitmap, IntPoint source_position, ColorSpace const& color_space) const
{
    auto color_type = to_skia_color_type(bitmap.format());
    auto alpha_type = to_skia_alpha_type(bitmap.format(), bitmap.alpha_type());
    auto image_info = SkImageInfo::Make(bitmap.width(), bitmap.height(), color_type, alpha_type, skia_color_space_of_pixels(color_space));
    SkPixmap const pixmap(image_info, bitmap.begin(), bitmap.pitch());

    if (impl().holds_unpremultiplied_pixels) {
        // NB: The surface hands out its pixels as they are when asked for premultiplied ones in its own color space.
        //     Told that they are unpremultiplied, Skia converts them to what the bitmap asks for.
        if (bitmap.width() <= 0 || bitmap.height() <= 0)
            return;
        auto surface_pixels_info = impl().surface->imageInfo().makeWH(bitmap.width(), bitmap.height());
        auto surface_pixels = ByteBuffer::create_uninitialized(surface_pixels_info.computeMinByteSize());
        if (surface_pixels.is_error())
            return;
        SkPixmap const surface_pixmap(surface_pixels_info, surface_pixels.value().data(), surface_pixels_info.minRowBytes());
        if (!impl().surface->readPixels(surface_pixmap, source_position.x(), source_position.y()))
            return;
        SkPixmap const unpremultiplied_pixmap(surface_pixels_info.makeAlphaType(kUnpremul_SkAlphaType), surface_pixels.value().data(), surface_pixels_info.minRowBytes());
        unpremultiplied_pixmap.readPixels(pixmap);
        return;
    }

    auto surface_color_space = impl().surface->imageInfo().refColorSpace();
    if (SkColorSpace::Equals(surface_color_space.get(), image_info.colorSpace())) {
        impl().surface->readPixels(pixmap, source_position.x(), source_position.y());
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
        if (!impl().surface->readPixels(unpremultiplied_pixmap, source_position.x(), source_position.y() + y))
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

void PaintingSurface::write_from_bitmap(Bitmap const& bitmap, IntPoint destination_position, ColorSpace const& color_space)
{
    auto color_type = to_skia_color_type(bitmap.format());
    auto alpha_type = to_skia_alpha_type(bitmap.format(), bitmap.alpha_type());
    auto image_info = SkImageInfo::Make(bitmap.width(), bitmap.height(), color_type, alpha_type, skia_color_space_of_pixels(color_space));
    SkPixmap const pixmap(image_info, bitmap.begin(), bitmap.pitch());
    impl().surface_for_writing().writePixels(pixmap, destination_position.x(), destination_position.y());
}

template<>
sk_sp<SkImage> PaintingSurface::sk_image_snapshot() const;

void PaintingSurface::copy_from_surface(PaintingSurface& source)
{
    source.flush();

    // OPTIMIZATION: Pixels in memory are written straight into this surface, which for a surface on the GPU is one
    //               upload. A snapshot of them would copy them first, and the GPU would upload the copy into a texture
    //               of its own before drawing it here.
    SkPixmap source_pixels;
    if (source.size() == size() && source.impl().surface->peekPixels(&source_pixels)) {
        impl().surface_for_writing().writePixels(source_pixels, 0, 0);
        return;
    }

    auto image = source.sk_image_snapshot<sk_sp<SkImage>>();
    if (!image)
        return;

    SkPaint paint;
    paint.setBlendMode(SkBlendMode::kSrc);
    canvas().drawImageRect(
        image.get(),
        SkRect::MakeIWH(image->width(), image->height()),
        SkRect::MakeIWH(size().width(), size().height()),
        SkSamplingOptions {},
        &paint,
        SkCanvas::kStrict_SrcRectConstraint);
}

IntSize PaintingSurface::size() const
{
    IntSize size;
    Compositor::RustFFI::compositor_painting_surface_size(this, &size);
    return size;
}

IntRect PaintingSurface::rect() const
{
    return { {}, size() };
}

SkCanvas& PaintingSurface::canvas() const
{
    return *impl().surface_for_writing().getCanvas();
}

SkSurface& PaintingSurface::sk_surface() const
{
    return *impl().surface;
}

void PaintingSurface::notify_content_will_change()
{
    auto& surface_impl = impl();
    surface_impl.image_borrowing_wrapped_texture = nullptr;
    surface_impl.surface->notifyContentWillChange(surface_impl.is_drawn_outside_skia ? SkSurface::kRetain_ContentChangeMode : SkSurface::kDiscard_ContentChangeMode);
}

static sk_sp<SkImage> image_borrowing_texture_of(SkSurface& surface, GrSurfaceOrigin origin)
{
    auto texture = SkSurfaces::GetBackendTexture(&surface, SkSurfaces::BackendHandleAccess::kFlushRead);
    if (!texture.isValid())
        return nullptr;
    auto image_info = surface.imageInfo();
    return SkImages::BorrowTextureFrom(surface.recordingContext(), texture, origin, image_info.colorType(), image_info.alphaType(), image_info.refColorSpace());
}

template<>
sk_sp<SkImage> PaintingSurface::sk_image_snapshot() const
{
    auto& surface_impl = impl();
    if (surface_impl.is_drawn_outside_skia && surface_impl.origin_of_wrapped_texture.has_value() && !surface_impl.image_borrowing_wrapped_texture)
        surface_impl.image_borrowing_wrapped_texture = image_borrowing_texture_of(*surface_impl.surface, *surface_impl.origin_of_wrapped_texture);
    auto snapshot = surface_impl.image_borrowing_wrapped_texture ? surface_impl.image_borrowing_wrapped_texture : surface_impl.surface->makeImageSnapshot();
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
    auto& surface = *surface_impl.surface;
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

    auto image = sk_image_snapshot<sk_sp<SkImage>>();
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

RefPtr<SkiaBackendContext> PaintingSurface::skia_backend_context() const
{
    return impl().context;
}

bool PaintingSurface::wraps_shared_image() const
{
    return impl().wraps_shared_image;
}

void PaintingSurface::set_on_flush(Function<void(PaintingSurface&)> on_flush)
{
    impl().on_flush = move(on_flush);
}

void PaintingSurface::flush()
{
    auto& surface_impl = impl();
#ifdef AK_OS_MACOS
    surface_impl.finish_iosurface_writes();
#endif
    if (surface_impl.on_flush)
        surface_impl.on_flush(*this);
}

void PaintingSurface::flush_and_submit()
{
    if (auto context = skia_backend_context())
        context->flush_and_submit(*this);
    flush();
}

void PaintingSurface::flush_and_submit_async(Function<void()>&& did_finish)
{
    auto context = skia_backend_context();
    if (context)
        context->flush_and_submit_async(*this, move(did_finish));
    flush();
    if (!context)
        did_finish();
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
