/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <Compositor/CompositorCoreRustFFI.h>
#include <Compositor/PresentableSurface.h>
#include <Compositor/SkiaBackendContext.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/SharedImageBuffer.h>

#ifdef USE_DIRECTX
#    include <AK/Windows.h>
#    include <LibGfx/D3DSharedTexture.h>
#    include <LibGfx/Direct3DContext.h>
#    include <d3d11.h>
#    include <gpu/ganesh/GrDirectContext.h>
#endif

namespace Compositor {

static NonnullRefPtr<PresentableSurface> adopt_presentable_surface(PresentableSurface const* surface)
{
    return adopt_ref(const_cast<PresentableSurface&>(*surface));
}

static NonnullRefPtr<PresentableSurface> create_with_window_server_surface(NonnullRefPtr<Gfx::PaintingSurface> painting_surface, Gfx::PaintingSurface::Origin origin, RustFFI::FfiWindowServerSurface window_server_surface)
{
    return adopt_presentable_surface(RustFFI::compositor_presentable_surface_create(
        painting_surface.ptr(),
        origin == Gfx::PaintingSurface::Origin::BottomLeft,
        window_server_surface));
}

NonnullRefPtr<PresentableSurface> PresentableSurface::create(NonnullRefPtr<Gfx::PaintingSurface> painting_surface, Gfx::PaintingSurface::Origin origin)
{
    return create_with_window_server_surface(move(painting_surface), origin, { .kind = RustFFI::WindowServerSurfaceKind::None, .handle = nullptr, .owner = {} });
}

#ifdef USE_DIRECTX
static ErrorOr<NonnullRefPtr<PresentableSurface>> create_surface_shown_by_window_server(Gfx::IntSize, Gfx::SkiaBackendContext&);
#endif

ErrorOr<NonnullRefPtr<PresentableSurface>> PresentableSurface::try_create_for_stores([[maybe_unused]] Gfx::IntSize size, [[maybe_unused]] RefPtr<Gfx::SkiaBackendContext> const& skia_backend_context)
{
#ifdef AK_OS_MACOS
    return try_create_over_new_iosurface(size, skia_backend_context);
#elif defined(USE_DIRECTX)
    if (skia_backend_context && skia_backend_context->can_hold_texture_of_size(size))
        return create_surface_shown_by_window_server(size, *skia_backend_context);
    auto painting_surface = TRY(Gfx::PaintingSurface::try_create_with_size(size, Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, skia_backend_context, {}, Gfx::PaintingSurface::TextAntialiasing::LCD));
    return create_copied_into_swap_chain(move(painting_surface), Gfx::PaintingSurface::Origin::TopLeft);
#else
    return Error::from_string_literal("No window server shows the stores");
#endif
}

#ifdef AK_OS_MACOS
NonnullRefPtr<PresentableSurface> PresentableSurface::create_over_iosurface(NonnullRefPtr<Gfx::PaintingSurface> painting_surface, Gfx::PaintingSurface::Origin origin, Gfx::SharedImageBuffer const& buffer, OwnPtr<Gfx::SharedImageBuffer> owned_buffer)
{
    RustFFI::FfiCppObject owner {};
    if (owned_buffer) {
        owner.object = owned_buffer.leak_ptr();
        owner.destroy = [](void* buffer) { (void)adopt_own(*static_cast<Gfx::SharedImageBuffer*>(buffer)); };
    }
    return create_with_window_server_surface(move(painting_surface), origin, { .kind = RustFFI::WindowServerSurfaceKind::IOSurface, .handle = buffer.iosurface_handle().core_foundation_pointer(), .owner = owner });
}

ErrorOr<NonnullRefPtr<PresentableSurface>> PresentableSurface::try_create_over_new_iosurface(Gfx::IntSize size, RefPtr<Gfx::SkiaBackendContext> const& skia_backend_context, Gfx::PixelRange pixel_range)
{
    if (!skia_backend_context && pixel_range == Gfx::PixelRange::Extended)
        return Error::from_string_literal("An extended-range IOSurface requires a GPU context");
    auto buffer = make<Gfx::SharedImageBuffer>(TRY(Gfx::SharedImageBuffer::try_create(size, pixel_range)));
    auto painting_surface = skia_backend_context
        ? TRY(Gfx::PaintingSurface::create_from_shared_image_buffer(*buffer, *skia_backend_context))
        : Gfx::PaintingSurface::wrap_iosurface_bitmap(*buffer);
    auto const& buffer_of_surface = *buffer;
    return create_over_iosurface(move(painting_surface), Gfx::PaintingSurface::Origin::TopLeft, buffer_of_surface, move(buffer));
}
#endif

#ifdef USE_DIRECTX
NonnullRefPtr<PresentableSurface> PresentableSurface::create_over_d3d_shared_texture(NonnullRefPtr<Gfx::PaintingSurface> painting_surface, Gfx::PaintingSurface::Origin origin, NonnullRefPtr<Gfx::D3DSharedTexture> shared_texture, ID3D11Texture2D& d3d11_texture)
{
    RustFFI::FfiCppObject owner {
        .object = &shared_texture.leak_ref(),
        .destroy = [](void* texture) { static_cast<Gfx::D3DSharedTexture*>(texture)->unref(); },
    };
    return create_with_window_server_surface(move(painting_surface), origin, { .kind = RustFFI::WindowServerSurfaceKind::D3DSharedTexture, .handle = &d3d11_texture, .owner = owner });
}

NonnullRefPtr<PresentableSurface> PresentableSurface::create_copied_into_swap_chain(NonnullRefPtr<Gfx::PaintingSurface> painting_surface, Gfx::PaintingSurface::Origin origin)
{
    return create_with_window_server_surface(move(painting_surface), origin, { .kind = RustFFI::WindowServerSurfaceKind::CopiedIntoSwapChain, .handle = nullptr, .owner = {} });
}

// A surface that the window server shows as it is where it can, which is a texture shared with it where the main thread's
// context paints on Direct3D 12, and one that is copied into a swap chain otherwise.
static ErrorOr<NonnullRefPtr<PresentableSurface>> create_surface_shown_by_window_server(Gfx::IntSize size, Gfx::SkiaBackendContext& skia_backend_context)
{
    auto main_thread_context = Gfx::SkiaBackendContext::the_main_thread_context();
    if (!size.is_empty() && &skia_backend_context == main_thread_context.ptr() && skia_backend_context.sk_context() && skia_backend_context.sk_context()->backend() == GrBackendApi::kDirect3D) {
        if (auto* device = static_cast<ID3D11Device*>(RustFFI::compositor_window_server_d3d11_device(skia_backend_context.direct3d_context().adapter()))) {
            auto d3d11_texture = TRY(Gfx::D3DSharedTexture::create_d3d11_texture(*device, size));
            auto shared_texture = TRY(Gfx::D3DSharedTexture::open(skia_backend_context.direct3d_context(), *d3d11_texture.Get()));
            auto painting_surface = TRY(Gfx::PaintingSurface::create_from_d3d_texture_also_drawn_from(skia_backend_context, shared_texture, Gfx::PaintingSurface::Origin::TopLeft, Gfx::PaintingSurface::TextAntialiasing::LCD));
            return PresentableSurface::create_over_d3d_shared_texture(move(painting_surface), Gfx::PaintingSurface::Origin::TopLeft, move(shared_texture), *d3d11_texture.Get());
        }
    }
    auto painting_surface = TRY(Gfx::PaintingSurface::try_create_with_size(size, Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, skia_backend_context, {}, Gfx::PaintingSurface::TextAntialiasing::LCD));
    return PresentableSurface::create_copied_into_swap_chain(move(painting_surface), Gfx::PaintingSurface::Origin::TopLeft);
}
#endif

Gfx::PaintingSurface& PresentableSurface::painting_surface() const
{
    return const_cast<Gfx::PaintingSurface&>(*RustFFI::compositor_presentable_surface_painting_surface(this));
}

bool PresentableSurface::is_busy() const
{
    return RustFFI::compositor_presentable_surface_is_busy(this);
}

void PresentableSurface::ref() const
{
    RustFFI::compositor_presentable_surface_retain(this);
}

void PresentableSurface::unref() const
{
    RustFFI::compositor_presentable_surface_release(this);
}

ErrorOr<NonnullRefPtr<PresentableSurface>> PresentableSurface::try_create(Gfx::IntSize size, RefPtr<Gfx::SkiaBackendContext> const& skia_backend_context, Gfx::PixelRange pixel_range)
{
    // NB: A surface larger than the GPU's largest texture can't be a sublayer of its own, so it's drawn into the frame
    //     from memory instead.
    [[maybe_unused]] bool gpu_can_hold_surface_as_one_texture = skia_backend_context && skia_backend_context->can_hold_texture_of_size(size);
#ifdef AK_OS_MACOS
    if (gpu_can_hold_surface_as_one_texture)
        return PresentableSurface::try_create_over_new_iosurface(size, skia_backend_context, pixel_range);
#elif defined(USE_DIRECTX)
    if (pixel_range == Gfx::PixelRange::Standard && gpu_can_hold_surface_as_one_texture)
        return create_surface_shown_by_window_server(size, *skia_backend_context);
#endif
    if (pixel_range == Gfx::PixelRange::Extended)
        return Error::from_string_literal("No window server surface for extended-range tiles");
    auto painting_surface = TRY(Gfx::PaintingSurface::try_create_with_size(size, Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, skia_backend_context));
    return PresentableSurface::create(move(painting_surface), Gfx::PaintingSurface::Origin::TopLeft);
}

}
