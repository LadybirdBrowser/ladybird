/*
 * Copyright (c) 2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// Define GL_GLEXT_PROTOTYPES before OpenGLContext.h pulls in the GL headers without it.
#define GL_GLEXT_PROTOTYPES 1
#include <GLES2/gl2.h>
#include <GLES2/gl2ext.h>
extern "C" {
#include <GLES2/gl2ext_angle.h>
}
#include <GLES3/gl3.h>

// Define EGL_EGLEXT_PROTOTYPES before eglext.h pulls in the ANGLE extension headers without it.
#define EGL_EGLEXT_PROTOTYPES 1
#include <EGL/egl.h>
#include <EGL/eglext.h>
extern "C" {
#include <EGL/eglext_angle.h>
}

#include <AK/HashMap.h>
#include <AK/OwnPtr.h>
#include <AK/ScopeGuard.h>
#include <AK/String.h>
#include <Compositor/PaintingSurface.h>
#include <LibCore/CrashHandler.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/SharedImageBuffer.h>
#ifdef USE_VULKAN_DMABUF_IMAGES
#    include <LibCore/Handle.h>
#    include <LibGfx/GBMAllocation.h>
#    include <LibGfx/VulkanImage.h>
#endif
#include <Compositor/OpenGLContext.h>
#include <Compositor/SkiaBackendContext.h>
#include <Compositor/SkiaUtils.h>

#include <core/SkCanvas.h>
#include <core/SkImage.h>

#ifdef USE_DIRECTX
#    include <LibCore/Handle.h>
#    include <LibGfx/D3DSharedTexture.h>
#    include <LibGfx/Direct3DContext.h>
#    include <d3d11_4.h>
#    include <d3d12.h>
#    include <wrl/client.h>
#endif

namespace Compositor {

using namespace Compositing::WebGL;

#ifdef USE_DIRECTX
struct D3DDrawingBufferSync {
    struct SharedFence {
        Microsoft::WRL::ComPtr<ID3D11Fence> d3d11;
        Microsoft::WRL::ComPtr<ID3D12Fence> d3d12;

        bool initialize(ID3D11Device5& device11, ID3D12Device& device12)
        {
            if (FAILED(device12.CreateFence(0, D3D12_FENCE_FLAG_SHARED, IID_PPV_ARGS(&d3d12))))
                return false;
            HANDLE handle = nullptr;
            if (FAILED(device12.CreateSharedHandle(d3d12.Get(), nullptr, GENERIC_ALL, nullptr, &handle)))
                return false;
            auto shared_handle = Core::Handle::adopt(handle);
            return SUCCEEDED(device11.OpenSharedFence(shared_handle.native(), IID_PPV_ARGS(&d3d11)));
        }
    };

    static Optional<D3DDrawingBufferSync> create(EGLDisplay, ID3D12Device&);
    bool synchronize(ID3D12CommandQueue&);

    Microsoft::WRL::ComPtr<ID3D11DeviceContext4> angle_context;
    SharedFence drawing_finished;
    SharedFence compositing_finished;
    u64 value { 0 };
};
#endif

#ifdef ENABLE_WEBGL
static HashMap<EGLDisplay, size_t> s_context_counts;

static void terminate_display_without_contexts(EGLDisplay display)
{
    if (s_context_counts.contains(display))
        return;
    if (!eglTerminate(display))
        dbgln("Compositor: Failed to terminate the EGL display: {:#x}", eglGetError());
}
#endif

struct OpenGLContext::ColorBuffer {
    RefPtr<Gfx::PaintingSurface> painting_surface;
#ifdef AK_OS_MACOS
    OwnPtr<Gfx::SharedImageBuffer> shared_image_buffer;
#endif
#if defined(AK_OS_MACOS) || defined(USE_DIRECTX)
    RefPtr<PresentableSurface> presentable_surface;
#endif
    EGLSurface surface { EGL_NO_SURFACE };
#if defined(USE_VULKAN_DMABUF_IMAGES) || defined(USE_DIRECTX)
    EGLImage egl_image { EGL_NO_IMAGE };
#endif
    GLuint texture { 0 };

    bool is_allocated() const { return painting_surface; }
};

struct OpenGLContext::Impl {
    AK_ALLOC_WITH_KMALLOC;

    EGLDisplay display { EGL_NO_DISPLAY };
    EGLConfig config { EGL_NO_CONFIG_KHR };
    EGLContext context { EGL_NO_CONTEXT };

    GLuint framebuffer { 0 };
    GLuint depth_buffer { 0 };
    // With antialiasing, the default framebuffer draws into multisampled renderbuffers, and is resolved into this one,
    // which holds the color buffer, before the drawing buffer is read or presented.
    GLuint resolve_framebuffer { 0 };
    GLuint multisample_color_buffer { 0 };
    EGLint texture_target { 0 };
    bool uses_cpu_painting_surface { false };
    Optional<bool> supports_copy_texture {};
    Optional<bool> reports_loss {};
    GLenum reset_status { GL_NO_ERROR };
    bool is_gpu_reset { false };

    // A shared drawing buffer is composited straight from GPU memory, so presenting moves the default framebuffer
    // to another color buffer instead of letting the page draw over the frame being composited. Besides the
    // presented buffer and the one being drawn, a third holds the frame presented before, which a raster submitted
    // before the latest present may still be reading on the GPU. A fourth is allocated only while the window server
    // shows the buffers itself and still reads the other two. The CPU painting surface is a copy made when
    // presenting, so it only uses the first.
    static constexpr size_t usual_color_buffer_count = 3;
    Array<ColorBuffer, usual_color_buffer_count + 1> color_buffers {};
    // What Skia draws for an upload into one of the page's textures, at the size of the latest upload.
    ColorBuffer upload_color_buffer {};
    Gfx::IntSize upload_color_buffer_size {};
    EGLSync upload_copy_fence { EGL_NO_SYNC };
    size_t drawing_color_buffer_index { 0 };
    Optional<size_t> presented_color_buffer_index {};

#ifdef USE_DIRECTX
    Optional<D3DDrawingBufferSync> drawing_buffer_sync {};
#endif

#ifdef USE_VULKAN_DMABUF_IMAGES
    struct {
        PFNEGLQUERYDMABUFFORMATSEXTPROC query_dma_buf_formats { nullptr };
        PFNEGLQUERYDMABUFMODIFIERSEXTPROC query_dma_buf_modifiers { nullptr };
    } ext_procs;
#endif
};

OpenGLContext::OpenGLContext(RefPtr<Gfx::SkiaBackendContext> skia_backend_context, Impl impl, WebGLVersion webgl_version, DrawingBufferOptions drawing_buffer_options)
    : m_skia_backend_context(move(skia_backend_context))
    , m_impl(make<Impl>(move(impl)))
    , m_webgl_version(webgl_version)
    , m_drawing_buffer_options(drawing_buffer_options)
{
#ifdef ENABLE_WEBGL
    ++s_context_counts.ensure(m_impl->display);
#endif
#ifdef USE_DIRECTX
    if (!m_impl->uses_cpu_painting_surface)
        m_impl->drawing_buffer_sync = D3DDrawingBufferSync::create(m_impl->display, *m_skia_backend_context->direct3d_context().device());
#endif
}

OpenGLContext::~OpenGLContext()
{
#ifdef ENABLE_WEBGL
    free_surface_resources();
    eglMakeCurrent(m_impl->display, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
    eglDestroyContext(m_impl->display, m_impl->context);
#    ifdef USE_DIRECTX
    m_impl->drawing_buffer_sync.clear();
#    endif
    auto it = s_context_counts.find(m_impl->display);
    if (--it->value == 0)
        s_context_counts.remove(it);
    terminate_display_without_contexts(m_impl->display);
#endif
}

void OpenGLContext::free_surface_resources()
{
#ifdef ENABLE_WEBGL
    make_current_unless_lost();

    if (m_impl->framebuffer) {
        glDeleteFramebuffers(1, &m_impl->framebuffer);
        m_impl->framebuffer = 0;
    }

    if (m_impl->depth_buffer) {
        glDeleteRenderbuffers(1, &m_impl->depth_buffer);
        m_impl->depth_buffer = 0;
    }

    if (m_impl->resolve_framebuffer) {
        glDeleteFramebuffers(1, &m_impl->resolve_framebuffer);
        m_impl->resolve_framebuffer = 0;
    }

    if (m_impl->multisample_color_buffer) {
        glDeleteRenderbuffers(1, &m_impl->multisample_color_buffer);
        m_impl->multisample_color_buffer = 0;
    }

    for (auto& color_buffer : m_impl->color_buffers)
        free_color_buffer(color_buffer);
    wait_for_copy_out_of_upload_color_buffer();
    free_color_buffer(m_impl->upload_color_buffer);
    m_impl->upload_color_buffer_size = {};
    m_impl->drawing_color_buffer_index = 0;
    m_impl->presented_color_buffer_index.clear();
#endif
}

void OpenGLContext::free_color_buffer([[maybe_unused]] ColorBuffer& color_buffer)
{
#ifdef ENABLE_WEBGL
    if (color_buffer.texture) {
        glDeleteTextures(1, &color_buffer.texture);
        color_buffer.texture = 0;
    }

#    if defined(USE_VULKAN_DMABUF_IMAGES) || defined(USE_DIRECTX)
    if (color_buffer.egl_image != EGL_NO_IMAGE) {
        eglDestroyImage(m_impl->display, color_buffer.egl_image);
        color_buffer.egl_image = EGL_NO_IMAGE;
    }
#    endif

    if (color_buffer.surface != EGL_NO_SURFACE) {
#    ifdef AK_OS_MACOS
        eglReleaseTexImage(m_impl->display, color_buffer.surface, EGL_BACK_BUFFER);
#    endif
        eglDestroySurface(m_impl->display, color_buffer.surface);
        color_buffer.surface = EGL_NO_SURFACE;
    }

    // NB: The compositor may still hold the painting surface of the presented buffer; it keeps the shared image alive.
    color_buffer.painting_surface = nullptr;
#    ifdef AK_OS_MACOS
    color_buffer.shared_image_buffer = nullptr;
#    endif
#    if defined(AK_OS_MACOS) || defined(USE_DIRECTX)
    color_buffer.presentable_surface = nullptr;
#    endif
#endif
}

#ifdef ENABLE_WEBGL
static EGLConfig get_egl_config(EGLDisplay display)
{
    EGLint const config_attribs[] = {
#    ifdef USE_VULKAN_DMABUF_IMAGES
        // GBM can expose only window configs. We bind no EGL surface and import the drawing buffer as an EGLImage.
        EGL_SURFACE_TYPE, EGL_DONT_CARE,
#    else
        EGL_SURFACE_TYPE, EGL_PBUFFER_BIT,
#    endif
        EGL_RENDERABLE_TYPE, EGL_OPENGL_ES2_BIT,
        EGL_RED_SIZE, 8,
        EGL_GREEN_SIZE, 8,
        EGL_BLUE_SIZE, 8,
        EGL_ALPHA_SIZE, 8,
        EGL_DEPTH_SIZE, 24,
        EGL_STENCIL_SIZE, 8,
        EGL_NONE
    };

    EGLint number_of_configs = 0;
    if (!eglChooseConfig(display, config_attribs, NULL, 0, &number_of_configs) || number_of_configs == 0)
        return EGL_NO_CONFIG_KHR;

    Vector<EGLConfig> configs;
    configs.resize(number_of_configs);
    if (!eglChooseConfig(display, config_attribs, configs.data(), number_of_configs, &number_of_configs))
        return EGL_NO_CONFIG_KHR;
    return number_of_configs > 0 ? configs[0] : EGL_NO_CONFIG_KHR;
}

static bool extension_list_contains(GLenum list, StringView extension)
{
    auto const* extensions = reinterpret_cast<char const*>(glGetString(list));
    return extensions && StringView { extensions, strlen(extensions) }.split_view(' ').contains_slow(extension);
}
#endif

#ifdef USE_DIRECTX
static Microsoft::WRL::ComPtr<ID3D11Device1> get_d3d11_device(EGLDisplay display)
{
    EGLAttrib device = 0;
    if (!eglQueryDisplayAttribEXT(display, EGL_DEVICE_EXT, &device))
        return {};
    EGLAttrib d3d11_device = 0;
    if (!eglQueryDeviceAttribEXT(reinterpret_cast<EGLDeviceEXT>(device), EGL_D3D11_DEVICE_ANGLE, &d3d11_device))
        return {};
    Microsoft::WRL::ComPtr<ID3D11Device1> d3d11_device1;
    if (FAILED(reinterpret_cast<ID3D11Device*>(d3d11_device)->QueryInterface(IID_PPV_ARGS(&d3d11_device1))))
        return {};
    return d3d11_device1;
}

Optional<D3DDrawingBufferSync> D3DDrawingBufferSync::create(EGLDisplay display, ID3D12Device& skia_device)
{
    auto device = get_d3d11_device(display);
    Microsoft::WRL::ComPtr<ID3D11Device5> angle_device;
    if (!device || FAILED(device.As(&angle_device)))
        return {};

    Microsoft::WRL::ComPtr<ID3D11DeviceContext> context;
    angle_device->GetImmediateContext(&context);
    D3DDrawingBufferSync sync;
    if (FAILED(context.As(&sync.angle_context)))
        return {};
    if (!sync.drawing_finished.initialize(*angle_device.Get(), skia_device))
        return {};
    if (!sync.compositing_finished.initialize(*angle_device.Get(), skia_device))
        return {};
    return sync;
}

bool D3DDrawingBufferSync::synchronize(ID3D12CommandQueue& skia_queue)
{
    glFlush();
    ++value;
    if (FAILED(angle_context->Signal(drawing_finished.d3d11.Get(), value)))
        return false;
    angle_context->Flush();

    if (FAILED(skia_queue.Signal(compositing_finished.d3d12.Get(), value)))
        return false;
    if (FAILED(skia_queue.Wait(drawing_finished.d3d12.Get(), value)))
        return false;

    return SUCCEEDED(angle_context->Wait(compositing_finished.d3d11.Get(), value));
}
#endif

void const* OpenGLContext::address_of_function([[maybe_unused]] char const* name)
{
#ifdef ENABLE_WEBGL
    return reinterpret_cast<void const*>(eglGetProcAddress(name));
#else
    return nullptr;
#endif
}

static Optional<Gfx::DrmRenderNode> s_presentation_render_node;

WebGLDisplayPolicy webgl_display_policy(Optional<Gfx::DrmRenderNode> intended, Optional<Gfx::DrmRenderNode> reported)
{
    if (!intended.has_value() || intended == reported)
        return WebGLDisplayPolicy::AllowDmaBuf;
    if (!reported.has_value())
        return WebGLDisplayPolicy::UseCPUSurfaces;
    return WebGLDisplayPolicy::Reject;
}

void OpenGLContext::set_presentation_render_node(Gfx::DrmRenderNode node)
{
    s_presentation_render_node = node;
}

#ifdef USE_VULKAN_DMABUF_IMAGES
static Optional<Gfx::DrmRenderNode> egl_render_node(EGLDisplay display)
{
    EGLAttrib device = 0;
    if (!eglQueryDisplayAttribEXT(display, EGL_DEVICE_EXT, &device) || !device)
        return {};
    auto egl_device = reinterpret_cast<EGLDeviceEXT>(device);
    auto const* extensions = eglQueryDeviceStringEXT(egl_device, EGL_EXTENSIONS);
    if (!extensions || !StringView { extensions, strlen(extensions) }.split_view(' ').contains_slow("EGL_EXT_device_drm_render_node"sv))
        return {};
    auto const* path = eglQueryDeviceStringEXT(egl_device, EGL_DRM_RENDER_NODE_FILE_EXT);
    return Gfx::DrmRenderNode::from_device_path(path);
}
#endif

OwnPtr<OpenGLContext> OpenGLContext::create(RefPtr<Gfx::SkiaBackendContext> skia_backend_context, WebGLVersion webgl_version, [[maybe_unused]] DrawingBufferOptions drawing_buffer_options)
{
#ifdef ENABLE_WEBGL
    Optional<Gfx::DrmRenderNode> render_node;
#    ifdef USE_VULKAN_DMABUF_IMAGES
    render_node = skia_backend_context ? skia_backend_context->vulkan_context().render_node : s_presentation_render_node;
    if (render_node.has_value()) {
        auto device = Gfx::gbm_device_for_render_node(*render_node);
        if (device.is_error()) {
            dbgln("Failed to open the WebGL render node: {}", device.error());
        } else if (auto context = create_on_display(skia_backend_context, webgl_version, drawing_buffer_options, device.value(), render_node)) {
            return context;
        }
    }
#    endif
    return create_on_display(skia_backend_context, webgl_version, drawing_buffer_options, reinterpret_cast<void*>(EGL_DEFAULT_DISPLAY), render_node);
#else
    (void)skia_backend_context;
    (void)webgl_version;
    return {};
#endif
}

#ifdef ENABLE_WEBGL
OwnPtr<OpenGLContext> OpenGLContext::create_on_display(RefPtr<Gfx::SkiaBackendContext> const& skia_backend_context, WebGLVersion webgl_version, DrawingBufferOptions drawing_buffer_options, void* native_display, [[maybe_unused]] Optional<Gfx::DrmRenderNode> render_node)
{
    bool use_cpu_painting_surface = !skia_backend_context;

#    if !defined(AK_OS_MACOS) && !defined(USE_VULKAN_DMABUF_IMAGES) && !defined(USE_DIRECTX)
    if (!use_cpu_painting_surface)
        return {};
#    endif

    Vector<EGLAttrib, 8> display_attributes {
        EGL_PLATFORM_ANGLE_TYPE_ANGLE,
#    if defined(AK_OS_MACOS)
        EGL_PLATFORM_ANGLE_TYPE_METAL_ANGLE,
#    elif defined(USE_VULKAN_DMABUF_IMAGES) || (defined(AK_OS_LINUX) && !defined(AK_OS_ANDROID))
        EGL_PLATFORM_ANGLE_TYPE_OPENGL_ANGLE,
        EGL_PLATFORM_ANGLE_NATIVE_PLATFORM_TYPE_ANGLE,
        native_display ? EGL_PLATFORM_GBM_KHR : EGL_PLATFORM_SURFACELESS_MESA,
#    elif defined(AK_OS_WINDOWS)
        EGL_PLATFORM_ANGLE_TYPE_D3D11_ANGLE,
#    endif
    };
#    ifdef USE_VULKAN_DMABUF_IMAGES
    if (native_display) {
        display_attributes.append(EGL_PLATFORM_ANGLE_DEVICE_TYPE_ANGLE);
        display_attributes.append(EGL_PLATFORM_ANGLE_DEVICE_TYPE_EGL_ANGLE);
    }
#    endif
#    ifdef USE_DIRECTX
    // ANGLE can only open the textures that Skia composites if its device is on the same adapter as Skia's.
    if (!use_cpu_painting_surface) {
        auto adapter_luid = skia_backend_context->direct3d_context().adapter_luid();
        display_attributes.append(EGL_PLATFORM_ANGLE_D3D_LUID_HIGH_ANGLE);
        display_attributes.append(static_cast<i32>(adapter_luid >> 32));
        display_attributes.append(EGL_PLATFORM_ANGLE_D3D_LUID_LOW_ANGLE);
        display_attributes.append(static_cast<u32>(adapter_luid));
    }
#    endif
#    if defined(AK_OS_MACOS)
    // By default ANGLE's Metal backend writes an empty inline assembly statement into every loop body, so that the
    // Metal compiler does not delete loops that never end. In a shader compiled without fast math, which is any
    // shader that calls isnan() or isinf(), that statement can make the loops several times slower. With this
    // feature ANGLE marks only the loops it cannot prove to end. ANGLE keeps the pointer, hence the static array.
    static char const* angle_features_to_enable[] = { "ensureLoopForwardProgress", nullptr };
    display_attributes.append(EGL_FEATURE_OVERRIDES_ENABLED_ANGLE);
    display_attributes.append(reinterpret_cast<EGLAttrib>(angle_features_to_enable));
#    endif
    display_attributes.append(EGL_NONE);

    auto display = eglGetPlatformDisplay(EGL_PLATFORM_ANGLE_ANGLE, native_display, display_attributes.data());
    if (display == EGL_NO_DISPLAY) {
        dbgln("Failed to get EGL display");
        return {};
    }

    EGLint major, minor;
    if (!eglInitialize(display, &major, &minor)) {
        dbgln("Failed to initialize EGL");
        return {};
    }
    ScopeGuard terminate_display_unless_it_got_a_context = [&] { terminate_display_without_contexts(display); };

#    ifdef USE_VULKAN_DMABUF_IMAGES
    // ANGLE can fall back to the first available device if it fails to initialize the requested display.
    auto display_node = egl_render_node(display);
    switch (webgl_display_policy(render_node, display_node)) {
    case WebGLDisplayPolicy::AllowDmaBuf:
        break;
    case WebGLDisplayPolicy::UseCPUSurfaces:
        use_cpu_painting_surface = true;
        break;
    case WebGLDisplayPolicy::Reject:
        dbgln("Compositor: Rejecting WebGL display on render node {}, expected {}", display_node->to_byte_string(), render_node->to_byte_string());
        return {};
    }
#    endif

    auto* config = get_egl_config(display);
    if (config == EGL_NO_CONFIG_KHR) {
        dbgln("Failed to find EGLConfig");
        return {};
    }

    EGLint texture_target;
#    if defined(AK_OS_MACOS)
    if (use_cpu_painting_surface) {
        texture_target = EGL_TEXTURE_2D;
    } else {
        eglGetConfigAttrib(display, config, EGL_BIND_TO_TEXTURE_TARGET_ANGLE, &texture_target);
        VERIFY(texture_target == EGL_TEXTURE_RECTANGLE_ANGLE || texture_target == EGL_TEXTURE_2D);
    }
#    else
    texture_target = EGL_TEXTURE_2D;
#    endif

#    ifdef USE_VULKAN_DMABUF_IMAGES
    PFNEGLQUERYDMABUFFORMATSEXTPROC pfn_egl_query_dma_buf_formats_ext = nullptr;
    PFNEGLQUERYDMABUFMODIFIERSEXTPROC pfn_egl_query_dma_buf_modifiers_ext = nullptr;

    if (!use_cpu_painting_surface) {
        pfn_egl_query_dma_buf_formats_ext = reinterpret_cast<PFNEGLQUERYDMABUFFORMATSEXTPROC>(eglGetProcAddress("eglQueryDmaBufFormatsEXT"));
        if (!pfn_egl_query_dma_buf_formats_ext) {
            dbgln("eglQueryDmaBufFormatsEXT unavailable");
            return {};
        }

        pfn_egl_query_dma_buf_modifiers_ext = reinterpret_cast<PFNEGLQUERYDMABUFMODIFIERSEXTPROC>(eglGetProcAddress("eglQueryDmaBufModifiersEXT"));
        if (!pfn_egl_query_dma_buf_modifiers_ext) {
            dbgln("eglQueryDmaBufModifiersEXT unavailable");
            return {};
        }
    }
#    endif

    auto const* display_extensions = eglQueryString(display, EGL_EXTENSIONS);
    auto can_report_loss = display_extensions && StringView { display_extensions, strlen(display_extensions) }.split_view(' ').contains_slow("EGL_EXT_create_context_robustness"sv);
    EGLint context_attributes[] = {
        EGL_CONTEXT_CLIENT_VERSION,
        webgl_version == WebGLVersion::WebGL1 ? 2 : 3,
        EGL_CONTEXT_WEBGL_COMPATIBILITY_ANGLE,
        EGL_TRUE,
        EGL_ROBUST_RESOURCE_INITIALIZATION_ANGLE,
        EGL_TRUE,
        EGL_CONTEXT_OPENGL_BACKWARDS_COMPATIBLE_ANGLE,
        EGL_FALSE,
        // WebGL has no client arrays. With them, ANGLE's GL backend shares a default vertex array between contexts.
        EGL_CONTEXT_CLIENT_ARRAYS_ENABLED_ANGLE,
        EGL_FALSE,
#    ifdef USE_VULKAN_DMABUF_IMAGES
        // we need GL_OES_EGL_image
        EGL_EXTENSIONS_ENABLED_ANGLE,
        EGL_TRUE,
#    endif
        // NB: This has to stay the last attribute, since EGL_NONE ends the list.
        can_report_loss ? EGL_CONTEXT_OPENGL_RESET_NOTIFICATION_STRATEGY_EXT : EGL_NONE,
        can_report_loss ? EGL_LOSE_CONTEXT_ON_RESET_EXT : EGL_NONE,
        EGL_NONE,
        EGL_NONE,
    };
    auto context = eglCreateContext(display, config, EGL_NO_CONTEXT, context_attributes);
    if (context == EGL_NO_CONTEXT) {
        dbgln("Failed to create EGL context");
        return {};
    }

#    ifdef USE_DIRECTX
    if (!use_cpu_painting_surface) {
        eglMakeCurrent(display, EGL_NO_SURFACE, EGL_NO_SURFACE, context);
        // Drawing buffers are imported as EGL images, which a WebGL context leaves disabled.
        if (extension_list_contains(GL_REQUESTABLE_EXTENSIONS_ANGLE, "GL_OES_EGL_image"sv)) {
            glRequestExtensionANGLE("GL_OES_EGL_image");
        } else {
            dbgln("Compositor: ANGLE cannot import EGL images; falling back to a CPU painting surface");
            use_cpu_painting_surface = true;
        }
    }
#    endif

#    if defined(AK_OS_LINUX) && !defined(AK_OS_ANDROID)
    if (s_context_counts.is_empty() && eglMakeCurrent(display, EGL_NO_SURFACE, EGL_NO_SURFACE, context)) {
        ByteString node = "unavailable"sv;
#        ifdef USE_VULKAN_DMABUF_IMAGES
        if (display_node.has_value())
            node = display_node->to_byte_string();
#        endif
        auto const* renderer = reinterpret_cast<char const*>(glGetString(GL_RENDERER));
        Core::CrashHandler::record_webgl_device(node, renderer ? StringView { renderer, strlen(renderer) } : "unavailable"sv);
    }
#    endif

    return make<OpenGLContext>(skia_backend_context, Impl {
                                                         .display = display,
                                                         .config = config,
                                                         .context = context,
                                                         .texture_target = texture_target,
                                                         .uses_cpu_painting_surface = use_cpu_painting_surface,
#    ifdef USE_VULKAN_DMABUF_IMAGES
                                                         .ext_procs = {
                                                             .query_dma_buf_formats = pfn_egl_query_dma_buf_formats_ext,
                                                             .query_dma_buf_modifiers = pfn_egl_query_dma_buf_modifiers_ext,
                                                         },
#    endif
                                                     },
        webgl_version, drawing_buffer_options);
}

u32 OpenGLContext::color_buffer_texture_target() const
{
    // A CPU painting surface's texture is always a 2D one, even after a fallback from a rectangle-texture config.
    if (m_impl->uses_cpu_painting_surface)
        return GL_TEXTURE_2D;
    return m_impl->texture_target == EGL_TEXTURE_RECTANGLE_ANGLE ? GL_TEXTURE_RECTANGLE_ANGLE : GL_TEXTURE_2D;
}

// Color buffers are also allocated when the canvas is resized and while presenting, between the page's commands, so
// setting one up must leave the page's texture binding alone.
template<typename Callback>
static void with_texture_bound(GLenum target, GLuint texture, Callback callback)
{
    GLint original_texture = 0;
    glGetIntegerv(target == GL_TEXTURE_RECTANGLE_ANGLE ? GL_TEXTURE_BINDING_RECTANGLE_ANGLE : GL_TEXTURE_BINDING_2D, &original_texture);
    glBindTexture(target, texture);
    callback();
    glBindTexture(target, original_texture);
}
#endif

#ifdef AK_OS_MACOS
bool OpenGLContext::allocate_iosurface_color_buffer(ColorBuffer& color_buffer, Gfx::IntSize size, Gfx::PaintingSurface::Origin origin)
{
    auto shared_image_buffer = Gfx::SharedImageBuffer::try_create(size);
    if (shared_image_buffer.is_error()) {
        dbgln("Compositor: Failed to allocate an IOSurface for WebGL: {}", shared_image_buffer.error());
        return false;
    }
    auto painting_surface = Gfx::PaintingSurface::create_from_shared_image_buffer(shared_image_buffer.value(), *m_skia_backend_context, origin);
    if (painting_surface.is_error()) {
        dbgln("Compositor: Failed to draw into an IOSurface for WebGL: {}", painting_surface.error());
        return false;
    }
    color_buffer.shared_image_buffer = make<Gfx::SharedImageBuffer>(shared_image_buffer.release_value());
    color_buffer.painting_surface = painting_surface.release_value();
    // NB: The window server shows the pixels of a surface as premultiplied ones.
    if (m_drawing_buffer_options.premultiplied_alpha)
        color_buffer.presentable_surface = PresentableSurface::create_over_iosurface(*color_buffer.painting_surface, origin, *color_buffer.shared_image_buffer);

    EGLint const surface_attributes[] = {
        EGL_WIDTH,
        size.width(),
        EGL_HEIGHT,
        size.height(),
        EGL_IOSURFACE_PLANE_ANGLE,
        0,
        EGL_TEXTURE_TARGET,
        m_impl->texture_target,
        EGL_TEXTURE_INTERNAL_FORMAT_ANGLE,
        GL_BGRA_EXT,
        EGL_TEXTURE_FORMAT,
        EGL_TEXTURE_RGBA,
        EGL_TEXTURE_TYPE_ANGLE,
        GL_UNSIGNED_BYTE,
        EGL_NONE,
        EGL_NONE,
    };
    color_buffer.surface = eglCreatePbufferFromClientBuffer(m_impl->display, EGL_IOSURFACE_ANGLE, color_buffer.shared_image_buffer->iosurface_handle().core_foundation_pointer(), m_impl->config, surface_attributes);

    make_current_unless_lost();

    glGenTextures(1, &color_buffer.texture);
    EGLBoolean result = EGL_FALSE;
    with_texture_bound(color_buffer_texture_target(), color_buffer.texture, [&] {
        result = eglBindTexImage(m_impl->display, color_buffer.surface, EGL_BACK_BUFFER);
    });
    if (result != EGL_TRUE) {
        dbgln("Compositor: Failed to draw WebGL into an IOSurface: {:#x}", eglGetError());
        free_color_buffer(color_buffer);
        return false;
    }
    return true;
}
#endif

#if defined(USE_VULKAN_DMABUF_IMAGES) || defined(USE_DIRECTX)
void OpenGLContext::create_texture_from_egl_image(ColorBuffer& color_buffer)
{
    make_current_unless_lost();

    glGenTextures(1, &color_buffer.texture);
    with_texture_bound(GL_TEXTURE_2D, color_buffer.texture, [&] {
        glEGLImageTargetTexture2DOES(GL_TEXTURE_2D, color_buffer.egl_image);
    });
}
#endif

#ifdef USE_DIRECTX
bool OpenGLContext::allocate_d3d_color_buffer(ColorBuffer& color_buffer, Gfx::IntSize size, Gfx::PaintingSurface::Origin origin)
{
    auto d3d11_device = get_d3d11_device(m_impl->display);
    if (!d3d11_device) {
        dbgln("Compositor: ANGLE's Direct3D 11 device is unavailable");
        return false;
    }

    // ANGLE draws into the texture from its own Direct3D 11 device, and Skia composites it from its Direct3D 12 device,
    // which opens it. The EGL image keeps a reference to the texture of ANGLE's device.
    auto d3d11_texture = Gfx::D3DSharedTexture::create_d3d11_texture(*d3d11_device.Get(), size);
    if (d3d11_texture.is_error()) {
        dbgln("Compositor: Failed to allocate a shared Direct3D texture for WebGL: {}", d3d11_texture.error());
        return false;
    }

    auto texture = Gfx::D3DSharedTexture::open(m_skia_backend_context->direct3d_context(), *d3d11_texture.value().Get());
    if (texture.is_error()) {
        dbgln("Compositor: Skia's device failed to open a shared Direct3D texture: {}", texture.error());
        return false;
    }

    color_buffer.egl_image = eglCreateImage(m_impl->display, EGL_NO_CONTEXT, EGL_D3D11_TEXTURE_ANGLE, static_cast<EGLClientBuffer>(d3d11_texture.value().Get()), nullptr);
    if (color_buffer.egl_image == EGL_NO_IMAGE) {
        dbgln("Compositor: eglCreateImage for a shared Direct3D texture failed: {:#x}", eglGetError());
        return false;
    }

    auto painting_surface = Gfx::PaintingSurface::create_from_d3d_texture_also_drawn_from(*m_skia_backend_context, texture.release_value(), origin);
    if (painting_surface.is_error()) {
        dbgln("Compositor: {}", painting_surface.error());
        free_color_buffer(color_buffer);
        return false;
    }
    color_buffer.painting_surface = painting_surface.release_value();
    color_buffer.presentable_surface = PresentableSurface::create_copied_into_swap_chain(*color_buffer.painting_surface, origin);

    create_texture_from_egl_image(color_buffer);
    return true;
}
#endif

#ifdef USE_VULKAN_DMABUF_IMAGES
bool OpenGLContext::allocate_vkimage_color_buffer(ColorBuffer& color_buffer, Gfx::IntSize size, Gfx::PaintingSurface::Origin origin)
{
    VERIFY(m_skia_backend_context);

    VkFormat vulkan_format = VK_FORMAT_B8G8R8A8_UNORM;
    uint32_t drm_format = Gfx::vk_format_to_drm_format(vulkan_format);

    // Ensure that our format is supported by the implementation.
    // FIXME: try other formats if not?
    EGLint num_formats = 0;
    m_impl->ext_procs.query_dma_buf_formats(m_impl->display, 0, nullptr, &num_formats);
    Vector<EGLint> egl_formats;
    egl_formats.resize(num_formats);
    m_impl->ext_procs.query_dma_buf_formats(m_impl->display, num_formats, egl_formats.data(), &num_formats);
    if (egl_formats.find(drm_format) == egl_formats.end()) {
        dbgln("Compositor: DMABUF format {:#x} is not supported by this driver; falling back to a CPU painting surface", drm_format);
        return false;
    }

    EGLint num_modifiers = 0;
    m_impl->ext_procs.query_dma_buf_modifiers(m_impl->display, drm_format, 0, nullptr, nullptr, &num_modifiers);
    Vector<uint64_t> egl_modifiers;
    egl_modifiers.resize(num_modifiers);
    Vector<EGLBoolean> external_only;
    external_only.resize(num_modifiers);
    m_impl->ext_procs.query_dma_buf_modifiers(m_impl->display, drm_format, num_modifiers, egl_modifiers.data(), external_only.data(), &num_modifiers);
    Vector<uint64_t> renderable_modifiers;
    for (int i = 0; i < num_modifiers; ++i) {
        if (!external_only[i]) {
            renderable_modifiers.append(egl_modifiers[i]);
        }
    }

    auto vulkan_image_or_error = Gfx::create_shared_vulkan_image(m_skia_backend_context->vulkan_context(), size.width(), size.height(), vulkan_format, renderable_modifiers);
    if (vulkan_image_or_error.is_error()) {
        dbgln("Compositor: create_shared_vulkan_image failed ({}); falling back to a CPU painting surface", vulkan_image_or_error.error());
        return false;
    }
    auto vulkan_image = vulkan_image_or_error.release_value();
    auto dma_buf = Core::Handle::adopt(vulkan_image->get_dma_buf_fd());
    if (!dma_buf.is_valid())
        return false;

    auto painting_surface = Gfx::PaintingSurface::create_from_vkimage(*m_skia_backend_context, vulkan_image, origin);
    if (painting_surface.is_error()) {
        dbgln("Compositor: {}; falling back to a CPU painting surface", painting_surface.error());
        return false;
    }
    color_buffer.painting_surface = painting_surface.release_value();

    EGLAttrib attribs[] = {
        EGL_WIDTH,
        size.width(),
        EGL_HEIGHT,
        size.height(),
        EGL_LINUX_DRM_FOURCC_EXT,
        drm_format,
        EGL_DMA_BUF_PLANE0_FD_EXT,
        dma_buf.fd(),
        EGL_DMA_BUF_PLANE0_OFFSET_EXT,
        0,
        EGL_DMA_BUF_PLANE0_PITCH_EXT,
        static_cast<uint32_t>(vulkan_image->info.row_pitch),
        EGL_DMA_BUF_PLANE0_MODIFIER_LO_EXT,
        static_cast<uint32_t>(vulkan_image->info.modifier & 0xffffffff),
        EGL_DMA_BUF_PLANE0_MODIFIER_HI_EXT,
        static_cast<uint32_t>(vulkan_image->info.modifier >> 32),
        EGL_NONE,
    };
    color_buffer.egl_image = eglCreateImage(m_impl->display, EGL_NO_CONTEXT, EGL_LINUX_DMA_BUF_EXT, nullptr, attribs);
    dma_buf.close();
    if (color_buffer.egl_image == EGL_NO_IMAGE) {
        dbgln("Compositor: eglCreateImage for the DMABUF failed; falling back to a CPU painting surface");
        free_color_buffer(color_buffer);
        return false;
    }

    create_texture_from_egl_image(color_buffer);
    return true;
}
#endif

#ifdef ENABLE_WEBGL
bool OpenGLContext::allocate_cpu_painting_surface(ColorBuffer& color_buffer)
{
    auto painting_surface = Gfx::PaintingSurface::try_create_with_size(m_size, Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied);
    if (painting_surface.is_error()) {
        dbgln("Compositor: Failed to allocate a CPU painting surface for WebGL: {}", painting_surface.error());
        return false;
    }
    color_buffer.painting_surface = painting_surface.release_value();

    make_current_unless_lost();

    glGenTextures(1, &color_buffer.texture);
    with_texture_bound(GL_TEXTURE_2D, color_buffer.texture, [&] {
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);

        auto has_pixel_buffer_objects = supports_pixel_buffer_objects();
        GLint original_pixel_unpack_buffer = 0;
        if (has_pixel_buffer_objects) {
            glGetIntegerv(GL_PIXEL_UNPACK_BUFFER_BINDING, &original_pixel_unpack_buffer);
            glBindBuffer(GL_PIXEL_UNPACK_BUFFER, 0);
        }
        glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA, m_size.width(), m_size.height(), 0, GL_RGBA, GL_UNSIGNED_BYTE, nullptr);
        if (has_pixel_buffer_objects)
            glBindBuffer(GL_PIXEL_UNPACK_BUFFER, original_pixel_unpack_buffer);
    });
    return true;
}

void OpenGLContext::copy_default_framebuffer_to_cpu_painting_surface()
{
    VERIFY(m_impl->uses_cpu_painting_surface);
    auto& painting_surface = m_impl->color_buffers[m_impl->drawing_color_buffer_index].painting_surface;
    VERIFY(painting_surface);

    // NB: Skia multiplies the colors of unpremultiplied pixels by their alpha as it writes them into the surface.
    auto alpha_type = m_drawing_buffer_options.premultiplied_alpha ? Gfx::AlphaType::Premultiplied : Gfx::AlphaType::Unpremultiplied;
    auto bitmap_or_error = Gfx::Bitmap::create(Gfx::BitmapFormat::RGBA8888, alpha_type, m_size);
    if (bitmap_or_error.is_error()) {
        dbgln("Compositor: Failed to read back a WebGL drawing buffer: {}", bitmap_or_error.error());
        m_impl->reset_status = GL_UNKNOWN_CONTEXT_RESET_EXT;
        return;
    }
    auto bitmap = bitmap_or_error.release_value();

    GLenum framebuffer_target = GL_FRAMEBUFFER;
    GLenum framebuffer_binding = GL_FRAMEBUFFER_BINDING;
    if (m_webgl_version == WebGLVersion::WebGL2) {
        framebuffer_target = GL_READ_FRAMEBUFFER;
        framebuffer_binding = GL_READ_FRAMEBUFFER_BINDING;
    }

    GLint original_framebuffer = 0;
    glGetIntegerv(framebuffer_binding, &original_framebuffer);

    GLint original_read_buffer = GL_COLOR_ATTACHMENT0;
    if (m_webgl_version == WebGLVersion::WebGL2)
        glGetIntegerv(GL_READ_BUFFER, &original_read_buffer);

    glBindFramebuffer(framebuffer_target, color_framebuffer());
    if (m_webgl_version == WebGLVersion::WebGL2)
        glReadBuffer(GL_COLOR_ATTACHMENT0);

    GLint original_pack_alignment = 0;
    glGetIntegerv(GL_PACK_ALIGNMENT, &original_pack_alignment);
    glPixelStorei(GL_PACK_ALIGNMENT, 4);

    auto has_pixel_buffer_objects = supports_pixel_buffer_objects();
    GLint original_pixel_pack_buffer = 0;
    if (has_pixel_buffer_objects) {
        glGetIntegerv(GL_PIXEL_PACK_BUFFER_BINDING, &original_pixel_pack_buffer);
        glBindBuffer(GL_PIXEL_PACK_BUFFER, 0);
    }

    auto has_pack_subimage_parameters = supports_pack_subimage_parameters();
    GLint original_pack_row_length = 0;
    GLint original_pack_skip_pixels = 0;
    GLint original_pack_skip_rows = 0;
    if (has_pack_subimage_parameters) {
        glGetIntegerv(GL_PACK_ROW_LENGTH, &original_pack_row_length);
        glGetIntegerv(GL_PACK_SKIP_PIXELS, &original_pack_skip_pixels);
        glGetIntegerv(GL_PACK_SKIP_ROWS, &original_pack_skip_rows);
        glPixelStorei(GL_PACK_ROW_LENGTH, 0);
        glPixelStorei(GL_PACK_SKIP_PIXELS, 0);
        glPixelStorei(GL_PACK_SKIP_ROWS, 0);
    }

    // ANGLE's Direct3D 11 backend waits for the GPU on every glReadPixels(), so the frame is read with one call. The
    // page's pack state decides where in the bitmap that call writes, so ANGLE is told the size of the bitmap and
    // refuses to write past it.
    VERIFY(bitmap->pitch() == static_cast<size_t>(m_size.width()) * sizeof(Gfx::RawPixel));
    glReadPixelsRobustANGLE(0, 0, m_size.width(), m_size.height(), GL_RGBA, GL_UNSIGNED_BYTE, static_cast<GLsizei>(bitmap->size_in_bytes()), nullptr, nullptr, nullptr, bitmap->scanline_u8(0));

    // GL's rows go from the bottom of the image up, so flip them into the bitmap's top-down order.
    for (int top = 0, bottom = m_size.height() - 1; top < bottom; ++top, --bottom) {
        auto* top_row = bitmap->scanline(top);
        auto* bottom_row = bitmap->scanline(bottom);
        for (int x = 0; x < m_size.width(); ++x)
            swap(top_row[x], bottom_row[x]);
    }

    if (has_pack_subimage_parameters) {
        glPixelStorei(GL_PACK_ROW_LENGTH, original_pack_row_length);
        glPixelStorei(GL_PACK_SKIP_PIXELS, original_pack_skip_pixels);
        glPixelStorei(GL_PACK_SKIP_ROWS, original_pack_skip_rows);
    }
    if (has_pixel_buffer_objects)
        glBindBuffer(GL_PIXEL_PACK_BUFFER, original_pixel_pack_buffer);
    glPixelStorei(GL_PACK_ALIGNMENT, original_pack_alignment);

    glBindFramebuffer(framebuffer_target, original_framebuffer);
    if (m_webgl_version == WebGLVersion::WebGL2)
        glReadBuffer(original_read_buffer);

    painting_surface->write_from_bitmap(*bitmap);
}
#endif

void OpenGLContext::allocate_painting_surface_if_needed()
{
#ifdef ENABLE_WEBGL
    if (!m_drawing_buffer_needs_allocation)
        return;
    m_drawing_buffer_needs_allocation = false;

    // The page's framebuffer and renderbuffer bindings outlive the drawing buffer, and those of the old default ones
    // move to the new ones.
    if (!make_current_unless_lost())
        return;
    auto webgl2 = m_webgl_version == WebGLVersion::WebGL2;
    GLint draw_framebuffer = 0;
    GLint read_framebuffer = 0;
    GLint renderbuffer = 0;
    glGetIntegerv(webgl2 ? GL_DRAW_FRAMEBUFFER_BINDING : GL_FRAMEBUFFER_BINDING, &draw_framebuffer);
    if (webgl2)
        glGetIntegerv(GL_READ_FRAMEBUFFER_BINDING, &read_framebuffer);
    glGetIntegerv(GL_RENDERBUFFER_BINDING, &renderbuffer);
    auto old_framebuffer = m_impl->framebuffer;
    auto old_renderbuffer = m_impl->depth_buffer;

    free_surface_resources();

    VERIFY(!m_size.is_empty());

    auto try_multisampling = m_drawing_buffer_options.antialias;
    while (true) {
        auto& color_buffer = m_impl->color_buffers[m_impl->drawing_color_buffer_index];
        // A driver can offer to share a drawing buffer with Skia and still fail to allocate one (an unsupported format
        // or modifier, or a failed import), so the context falls back to a CPU painting surface.
        if (!m_impl->uses_cpu_painting_surface && !allocate_color_buffer(color_buffer)) {
            m_impl->uses_cpu_painting_surface = true;
            free_surface_resources();
        }
        if (m_impl->uses_cpu_painting_surface && !allocate_cpu_painting_surface(color_buffer))
            m_impl->reset_status = GL_UNKNOWN_CONTEXT_RESET_EXT;
        if (!make_current_unless_lost())
            return;
        VERIFY(color_buffer.is_allocated());
        VERIFY(eglGetCurrentContext() == m_impl->context);

        glViewport(0, 0, m_size.width(), m_size.height());

        auto samples = try_multisampling ? drawing_buffer_sample_count() : 0;
        glGenFramebuffers(1, &m_impl->framebuffer);
        glBindFramebuffer(GL_FRAMEBUFFER, m_impl->framebuffer);
        if (samples > 0) {
            glGenRenderbuffers(1, &m_impl->multisample_color_buffer);
            glBindRenderbuffer(GL_RENDERBUFFER, m_impl->multisample_color_buffer);
            renderbuffer_storage(GL_RGBA8, samples);
            glFramebufferRenderbuffer(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_RENDERBUFFER, m_impl->multisample_color_buffer);
        } else {
            glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, color_buffer_texture_target(), color_buffer.texture, 0);
        }

        if (m_drawing_buffer_options.depth || m_drawing_buffer_options.stencil) {
            glGenRenderbuffers(1, &m_impl->depth_buffer);
            glBindRenderbuffer(GL_RENDERBUFFER, m_impl->depth_buffer);

            if (m_drawing_buffer_options.depth && m_drawing_buffer_options.stencil) {
                renderbuffer_storage(GL_DEPTH24_STENCIL8, samples);
                glFramebufferRenderbuffer(GL_FRAMEBUFFER, GL_DEPTH_STENCIL_ATTACHMENT, GL_RENDERBUFFER, m_impl->depth_buffer);
            } else if (m_drawing_buffer_options.depth) {
                renderbuffer_storage(GL_DEPTH_COMPONENT24, samples);
                glFramebufferRenderbuffer(GL_FRAMEBUFFER, GL_DEPTH_ATTACHMENT, GL_RENDERBUFFER, m_impl->depth_buffer);
            } else {
                VERIFY(m_drawing_buffer_options.stencil);
                renderbuffer_storage(GL_STENCIL_INDEX8, samples);
                glFramebufferRenderbuffer(GL_FRAMEBUFFER, GL_STENCIL_ATTACHMENT, GL_RENDERBUFFER, m_impl->depth_buffer);
            }
        }

        auto is_complete = glCheckFramebufferStatus(GL_FRAMEBUFFER) == GL_FRAMEBUFFER_COMPLETE;
        if (samples > 0) {
            glGenFramebuffers(1, &m_impl->resolve_framebuffer);
            glBindFramebuffer(GL_FRAMEBUFFER, m_impl->resolve_framebuffer);
            glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, color_buffer_texture_target(), color_buffer.texture, 0);
            is_complete = is_complete && glCheckFramebufferStatus(GL_FRAMEBUFFER) == GL_FRAMEBUFFER_COMPLETE;
            glBindFramebuffer(GL_FRAMEBUFFER, m_impl->framebuffer);
        }
        if (!make_current_unless_lost())
            return;
        if (is_complete)
            break;

        free_surface_resources();
        if (samples > 0) {
            try_multisampling = false;
            continue;
        }
        // A driver can also allocate a shared drawing buffer that it can't render to, which leaves the framebuffer
        // incomplete, so the context falls back to a CPU painting surface then as well.
        if (m_impl->uses_cpu_painting_surface) {
            dbgln("Compositor: Failed to draw WebGL into a CPU painting surface of {}x{}", m_size.width(), m_size.height());
            m_impl->reset_status = GL_UNKNOWN_CONTEXT_RESET_EXT;
            return;
        }
        m_impl->uses_cpu_painting_surface = true;
    }

    auto framebuffer_after_allocation = [&](GLint framebuffer) {
        return static_cast<GLuint>(framebuffer) == old_framebuffer ? m_impl->framebuffer : static_cast<GLuint>(framebuffer);
    };
    if (webgl2) {
        glBindFramebuffer(GL_DRAW_FRAMEBUFFER, framebuffer_after_allocation(draw_framebuffer));
        glBindFramebuffer(GL_READ_FRAMEBUFFER, framebuffer_after_allocation(read_framebuffer));
    } else {
        glBindFramebuffer(GL_FRAMEBUFFER, framebuffer_after_allocation(draw_framebuffer));
    }
    glBindRenderbuffer(GL_RENDERBUFFER, static_cast<GLuint>(renderbuffer) == old_renderbuffer ? m_impl->depth_buffer : static_cast<GLuint>(renderbuffer));
#endif
}

void OpenGLContext::set_size(Gfx::IntSize const& size)
{
    if (m_size != size)
        m_drawing_buffer_needs_allocation = true;
    m_size = size;
}

void OpenGLContext::make_current()
{
#ifdef ENABLE_WEBGL
    allocate_painting_surface_if_needed();
    make_current_unless_lost();
#endif
}

bool OpenGLContext::is_lost()
{
#ifdef ENABLE_WEBGL
    if (m_impl->reset_status != GL_NO_ERROR)
        return true;
    if (!m_impl->reports_loss.has_value())
        m_impl->reports_loss = extension_list_contains(GL_EXTENSIONS, "GL_EXT_robustness"sv);
    if (*m_impl->reports_loss)
        m_impl->reset_status = glGetGraphicsResetStatusEXT();
    if (m_impl->reset_status == GL_NO_ERROR)
        return false;
    // ANGLE gives the status "unknown" to a context that it loses by itself after an error, and never changes it again.
    // A driver can answer the same for a reset, but no longer once that is over.
    m_impl->is_gpu_reset = m_impl->reset_status != GL_UNKNOWN_CONTEXT_RESET_EXT || glGetGraphicsResetStatusEXT() == GL_NO_ERROR;
    return true;
#else
    return false;
#endif
}

RustFFI::ContextLoss OpenGLContext::loss()
{
#ifdef ENABLE_WEBGL
    if (!is_lost())
        return { .is_lost = false, .is_gpu_reset = false };
    return { .is_lost = true, .is_gpu_reset = m_impl->is_gpu_reset };
#else
    return { .is_lost = false, .is_gpu_reset = false };
#endif
}

RustFFI::ContextLoss OpenGLContext::loss_while_idle()
{
#ifdef ENABLE_WEBGL
    // With Metal, the errors of work that the GPU has finished only surface at a flush.
    if (make_current_unless_lost())
        glFlush();
#endif
    return loss();
}

// A lost context is never made current again. And GL calls have no effect without a current context.
bool OpenGLContext::make_current_unless_lost()
{
#ifdef ENABLE_WEBGL
    if (m_impl->reset_status == GL_NO_ERROR) {
        // NB: An error of the context that is current so far makes the switch away from it fail, and would look like
        //     one of this context.
        if (eglGetCurrentContext() != m_impl->context)
            eglMakeCurrent(m_impl->display, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
        if (!eglMakeCurrent(m_impl->display, EGL_NO_SURFACE, EGL_NO_SURFACE, m_impl->context))
            m_impl->reset_status = GL_UNKNOWN_CONTEXT_RESET_EXT;
    }
    if (!is_lost())
        return true;
    eglMakeCurrent(m_impl->display, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
#endif
    return false;
}

void OpenGLContext::flush_drawing_buffer()
{
#ifdef ENABLE_WEBGL
    make_current();
    if (is_lost())
        return;
    resolve_drawing_buffer();

    // "Before the drawing buffer is presented for compositing the implementation shall ensure that all rendering operations have been flushed to the drawing buffer."
    // With Metal, glFlush flushes the command buffer, but without waiting for it to be scheduled or completed.
    // eglWaitUntilWorkScheduledANGLE flushes the command buffer, and waits until it has been scheduled, hence the name.
    // eglWaitUntilWorkScheduledANGLE only has an effect on CGL and Metal backends, so we only use it on macOS.
#    if defined(AK_OS_MACOS)
    if (m_impl->uses_cpu_painting_surface)
        glFinish();
    else
        eglWaitUntilWorkScheduledANGLE(m_impl->display);
#    elif defined(USE_DIRECTX)
    if (!m_impl->uses_cpu_painting_surface && m_impl->drawing_buffer_sync.has_value()) {
        if (m_impl->drawing_buffer_sync->synchronize(*m_skia_backend_context->direct3d_context().queue()))
            return;
        glFinish();
        m_skia_backend_context->flush_and_submit(*drawing_buffer_surface());
        m_impl->drawing_buffer_sync.clear();
        return;
    }
    glFinish();
#    else
    // FIXME: CPU sync for now, but it would be better to export a fence and have Skia wait for it before reading from a
    //        shared surface
    glFinish();
#    endif

    if (m_impl->uses_cpu_painting_surface)
        copy_default_framebuffer_to_cpu_painting_surface();
#endif
}

void OpenGLContext::present_drawing_buffer([[maybe_unused]] bool preserve_drawing_buffer)
{
#ifdef ENABLE_WEBGL
    flush_drawing_buffer();
    if (is_lost())
        return;

    auto presented_index = m_impl->drawing_color_buffer_index;
    m_impl->presented_color_buffer_index = presented_index;
    if (m_impl->uses_cpu_painting_surface)
        return;

    // The page drew into the shared image behind Skia's back, so drop any snapshot Skia cached of it.
    auto& presented_color_buffer = m_impl->color_buffers[presented_index];
    presented_color_buffer.painting_surface->notify_content_will_change();

    auto next_index = next_color_buffer_index_after(presented_index);
    auto& next_color_buffer = m_impl->color_buffers[next_index];
    // NB: Without a second color buffer the page keeps drawing into the presented one, which a frame composited
    //     while it draws can catch half drawn.
    if (preserve_drawing_buffer && !supports_copy_texture())
        return;
    if (!next_color_buffer.is_allocated() && !allocate_color_buffer(next_color_buffer))
        return;
    if (!make_current_unless_lost())
        return;

    if (preserve_drawing_buffer) {
        glCopySubTextureCHROMIUM(presented_color_buffer.texture, 0, color_buffer_texture_target(), next_color_buffer.texture, 0,
            0, 0, 0, 0, m_size.width(), m_size.height(), GL_FALSE, GL_FALSE, GL_FALSE);
    }
    attach_color_buffer_to_default_framebuffer(next_color_buffer);
    m_impl->drawing_color_buffer_index = next_index;
#endif
}

#ifdef ENABLE_WEBGL
// The buffer after the presented one, unless the window server still reads it or a frame on its way there holds it.
// Then the other usual buffer, and when that one is busy too, the spare.
size_t OpenGLContext::next_color_buffer_index_after(size_t presented_index) const
{
    auto& color_buffers = m_impl->color_buffers;
    auto is_busy = [&](size_t index) {
#    if defined(AK_OS_MACOS) || defined(USE_DIRECTX)
        auto const& presentable_surface = color_buffers[index].presentable_surface;
        return presentable_surface && presentable_surface->is_busy();
#    else
        (void)index;
        return false;
#    endif
    };
    auto spare_index = Impl::usual_color_buffer_count;
    auto buffer_count = color_buffers[spare_index].is_allocated() ? color_buffers.size() : Impl::usual_color_buffer_count;
    for (size_t step = 1; step < buffer_count; ++step) {
        auto index = (presented_index + step) % buffer_count;
        if (!is_busy(index))
            return index;
    }
    if (!color_buffers[spare_index].is_allocated())
        return spare_index;
    return (presented_index + 1) % buffer_count;
}

bool OpenGLContext::allocate_color_buffer(ColorBuffer& color_buffer)
{
    if (!allocate_shared_color_buffer(color_buffer, m_size, Gfx::PaintingSurface::Origin::BottomLeft))
        return false;
    if (!m_drawing_buffer_options.premultiplied_alpha)
        color_buffer.painting_surface->set_holds_unpremultiplied_pixels();
    color_buffer.painting_surface->set_is_drawn_outside_skia();
    return true;
}

bool OpenGLContext::allocate_shared_color_buffer([[maybe_unused]] ColorBuffer& color_buffer, [[maybe_unused]] Gfx::IntSize size, [[maybe_unused]] Gfx::PaintingSurface::Origin origin)
{
#    if defined(AK_OS_MACOS)
    return allocate_iosurface_color_buffer(color_buffer, size, origin);
#    elif defined(USE_VULKAN_DMABUF_IMAGES)
    return allocate_vkimage_color_buffer(color_buffer, size, origin);
#    elif defined(USE_DIRECTX)
    return allocate_d3d_color_buffer(color_buffer, size, origin);
#    else
    return false;
#    endif
}

void OpenGLContext::attach_color_buffer_to_default_framebuffer(ColorBuffer const& color_buffer)
{
    GLenum framebuffer_target = GL_FRAMEBUFFER;
    GLenum framebuffer_binding = GL_FRAMEBUFFER_BINDING;
    if (m_webgl_version == WebGLVersion::WebGL2) {
        framebuffer_target = GL_DRAW_FRAMEBUFFER;
        framebuffer_binding = GL_DRAW_FRAMEBUFFER_BINDING;
    }
    GLint original_framebuffer = 0;
    glGetIntegerv(framebuffer_binding, &original_framebuffer);

    glBindFramebuffer(framebuffer_target, color_framebuffer());
    glFramebufferTexture2D(framebuffer_target, GL_COLOR_ATTACHMENT0, color_buffer_texture_target(), color_buffer.texture, 0);

    glBindFramebuffer(framebuffer_target, original_framebuffer);
}

bool OpenGLContext::supports_copy_texture()
{
    if (!m_impl->supports_copy_texture.has_value())
        m_impl->supports_copy_texture = extension_list_contains(GL_EXTENSIONS, "GL_CHROMIUM_copy_texture"sv);
    return *m_impl->supports_copy_texture;
}
#endif

// WebGL 2 runs on OpenGL ES 3, where this pixel store state is core. WebGL 1 runs on OpenGL ES 2, which only holds it
// while ANGLE has the extension for it enabled.
bool OpenGLContext::is_webgl2_or_has_enabled_extension([[maybe_unused]] StringView extension) const
{
#ifdef ENABLE_WEBGL
    return m_webgl_version == WebGLVersion::WebGL2 || extension_list_contains(GL_EXTENSIONS, extension);
#else
    return false;
#endif
}

bool OpenGLContext::supports_pixel_buffer_objects() const
{
    return is_webgl2_or_has_enabled_extension("GL_NV_pixel_buffer_object"sv);
}

bool OpenGLContext::supports_pack_subimage_parameters() const
{
    return is_webgl2_or_has_enabled_extension("GL_NV_pack_subimage"sv);
}

bool OpenGLContext::can_copy_images_into_textures()
{
#if defined(AK_OS_MACOS) || defined(USE_VULKAN_DMABUF_IMAGES)
    return m_skia_backend_context && !m_impl->uses_cpu_painting_surface && supports_copy_texture();
#else
    // FIXME: Windows shares color buffers too, but ANGLE's Direct3D 11 device may not have run a copy out of the upload
    //        buffer yet when Skia's Direct3D 12 device draws the next upload into it.
    return false;
#endif
}

#ifdef ENABLE_WEBGL
static Optional<GLenum> texture_binding_for_copy_destination(GLenum target)
{
    switch (target) {
    case GL_TEXTURE_2D:
        return GL_TEXTURE_BINDING_2D;
    case GL_TEXTURE_CUBE_MAP_POSITIVE_X:
    case GL_TEXTURE_CUBE_MAP_NEGATIVE_X:
    case GL_TEXTURE_CUBE_MAP_POSITIVE_Y:
    case GL_TEXTURE_CUBE_MAP_NEGATIVE_Y:
    case GL_TEXTURE_CUBE_MAP_POSITIVE_Z:
    case GL_TEXTURE_CUBE_MAP_NEGATIVE_Z:
        return GL_TEXTURE_BINDING_CUBE_MAP;
    default:
        return {};
    }
}
#endif

bool OpenGLContext::copy_image_into_bound_texture([[maybe_unused]] SkImage const& image, [[maybe_unused]] Gfx::IntSize source_size, [[maybe_unused]] Gfx::IntSize size, [[maybe_unused]] u32 target, [[maybe_unused]] i32 level, [[maybe_unused]] i32 xoffset, [[maybe_unused]] i32 yoffset, [[maybe_unused]] bool flip_y, [[maybe_unused]] bool premultiply_alpha)
{
#ifdef ENABLE_WEBGL
    auto destination_binding = texture_binding_for_copy_destination(target);
    if (!destination_binding.has_value() || size.is_empty() || is_lost() || !can_copy_images_into_textures())
        return false;

    // Skia waits for its own drawing to finish, but ANGLE runs the copy on its own queue, so the next upload must not
    // draw into the upload buffer until the copy out of it has run.
    wait_for_copy_out_of_upload_color_buffer();

    auto& upload_color_buffer = m_impl->upload_color_buffer;
    if (m_impl->upload_color_buffer_size != size) {
        free_color_buffer(upload_color_buffer);
        m_impl->upload_color_buffer_size = {};
        if (!allocate_shared_color_buffer(upload_color_buffer, size, Gfx::PaintingSurface::Origin::TopLeft))
            return false;
        m_impl->upload_color_buffer_size = size;
    }

    auto& canvas = upload_color_buffer.painting_surface->canvas();
    canvas.clear(SK_ColorTRANSPARENT);
    canvas.drawImageRect(&image, SkRect::MakeIWH(source_size.width(), source_size.height()), SkRect::MakeIWH(size.width(), size.height()), Gfx::to_skia_sampling_options(Gfx::ScalingMode::Bilinear), nullptr, SkCanvas::kStrict_SrcRectConstraint);
    m_skia_backend_context->flush_and_submit(*upload_color_buffer.painting_surface);

    if (!make_current_unless_lost())
        return false;
    GLint destination_texture = 0;
    glGetIntegerv(destination_binding.value(), &destination_texture);
    // The upload buffer holds premultiplied colors, as every Skia surface does.
    glCopySubTextureCHROMIUM(upload_color_buffer.texture, 0, target, destination_texture, level, xoffset, yoffset, 0, 0, size.width(), size.height(), flip_y, GL_FALSE, !premultiply_alpha);
    m_impl->upload_copy_fence = eglCreateSync(m_impl->display, EGL_SYNC_FENCE, nullptr);
    glFlush();
    return true;
#else
    return false;
#endif
}

void OpenGLContext::wait_for_copy_out_of_upload_color_buffer()
{
#ifdef ENABLE_WEBGL
    if (m_impl->upload_copy_fence == EGL_NO_SYNC)
        return;
    if (m_impl->reset_status == GL_NO_ERROR)
        eglClientWaitSync(m_impl->display, m_impl->upload_copy_fence, 0, EGL_FOREVER);
    eglDestroySync(m_impl->display, m_impl->upload_copy_fence);
    m_impl->upload_copy_fence = EGL_NO_SYNC;
#endif
}

RefPtr<Gfx::PaintingSurface> OpenGLContext::drawing_buffer_surface()
{
    return m_impl->color_buffers[m_impl->drawing_color_buffer_index].painting_surface;
}

RefPtr<Gfx::PaintingSurface> OpenGLContext::presented_surface()
{
    if (!m_impl->presented_color_buffer_index.has_value())
        return nullptr;
    return m_impl->color_buffers[*m_impl->presented_color_buffer_index].painting_surface;
}

RefPtr<PresentableSurface> OpenGLContext::presented_presentable_surface()
{
#if defined(AK_OS_MACOS) || defined(USE_DIRECTX)
    if (!m_impl->presented_color_buffer_index.has_value() || m_impl->uses_cpu_painting_surface)
        return nullptr;
    // When presenting could not move the page onto another buffer, it goes on drawing into the presented one, which
    // the window server would then show half drawn.
    if (*m_impl->presented_color_buffer_index == m_impl->drawing_color_buffer_index)
        return nullptr;
    return m_impl->color_buffers[*m_impl->presented_color_buffer_index].presentable_surface;
#else
    return nullptr;
#endif
}

u32 OpenGLContext::default_renderbuffer() const
{
    return m_impl->depth_buffer;
}

u32 OpenGLContext::default_framebuffer() const
{
    return m_impl->framebuffer;
}

u32 OpenGLContext::resolve_framebuffer() const
{
    return m_impl->resolve_framebuffer;
}

u32 OpenGLContext::color_framebuffer() const
{
    return m_impl->resolve_framebuffer ? m_impl->resolve_framebuffer : m_impl->framebuffer;
}

void OpenGLContext::resolve_drawing_buffer()
{
#ifdef ENABLE_WEBGL
    if (!m_impl->resolve_framebuffer)
        return;

    GLint original_read_framebuffer = 0;
    GLint original_draw_framebuffer = 0;
    glGetIntegerv(GL_READ_FRAMEBUFFER_BINDING, &original_read_framebuffer);
    glGetIntegerv(GL_DRAW_FRAMEBUFFER_BINDING, &original_draw_framebuffer);
    // A blit is clipped to the scissor box, which belongs to the page.
    auto scissor_test_was_enabled = glIsEnabled(GL_SCISSOR_TEST);
    glDisable(GL_SCISSOR_TEST);

    glBindFramebuffer(GL_READ_FRAMEBUFFER, m_impl->framebuffer);
    GLint original_read_buffer = 0;
    glGetIntegerv(GL_READ_BUFFER, &original_read_buffer);
    glReadBuffer(GL_COLOR_ATTACHMENT0);
    glBindFramebuffer(GL_DRAW_FRAMEBUFFER, m_impl->resolve_framebuffer);
    glBlitFramebuffer(0, 0, m_size.width(), m_size.height(), 0, 0, m_size.width(), m_size.height(), GL_COLOR_BUFFER_BIT, GL_NEAREST);
    glReadBuffer(original_read_buffer);

    if (scissor_test_was_enabled)
        glEnable(GL_SCISSOR_TEST);
    glBindFramebuffer(GL_READ_FRAMEBUFFER, original_read_framebuffer);
    glBindFramebuffer(GL_DRAW_FRAMEBUFFER, original_draw_framebuffer);
#endif
}

#ifdef ENABLE_WEBGL
int OpenGLContext::drawing_buffer_sample_count() const
{
    // FIXME: Multisample WebGL 1 drawing buffers too. On OpenGL ES 2, that takes ANGLE extensions which also let the
    //        page make framebuffer and renderbuffer calls that WebGL 1 rejects, so the bindings must reject them first.
    if (m_webgl_version != WebGLVersion::WebGL2)
        return 0;
    GLint max_samples = 0;
    glGetIntegerv(GL_MAX_SAMPLES, &max_samples);
    return min(4, max_samples);
}

void OpenGLContext::renderbuffer_storage(u32 internal_format, int samples)
{
    if (samples > 0)
        glRenderbufferStorageMultisample(GL_RENDERBUFFER, samples, internal_format, m_size.width(), m_size.height());
    else
        glRenderbufferStorage(GL_RENDERBUFFER, internal_format, m_size.width(), m_size.height());
}
#endif

}
