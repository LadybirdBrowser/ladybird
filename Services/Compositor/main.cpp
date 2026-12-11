/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ScopeGuard.h>
#include <Compositor/BackingStoreFactory.h>
#include <Compositor/ConnectionFromClient.h>
#include <Compositor/FontSkia.h>
#include <Compositor/MainDispatchQueue.h>
#include <Compositor/OpenGLContext.h>
#include <Compositor/Sandbox.h>
#include <Compositor/SkiaBackendContext.h>
#include <Compositor/VideoFrameSkia.h>
#include <LibCompositing/Types.h>
#include <LibCore/ArgsParser.h>
#include <LibCore/CrashHandler.h>
#include <LibCore/EventLoop.h>
#include <LibCore/InheritedHandles.h>
#include <LibCore/Platform/TaskRole.h>
#include <LibCore/Platform/ThreadQoS.h>
#include <LibCore/Process.h>
#include <LibCore/ResourceImplementationFile.h>
#include <LibCore/StatsLog.h>
#include <LibCore/System.h>
#include <LibGfx/Font/Font.h>
#include <LibGfx/GpuDeviceIdentity.h>
#include <LibIPC/SingleServer.h>
#include <LibMain/Main.h>
#include <LibPlatformFeatures/ProcessFeatures.h>

static Compositing::AdapterType adapter_type_from_rust(Compositor::RustFFI::FfiRendererAdapterType type)
{
    using Compositor::RustFFI::FfiRendererAdapterType;
    switch (type) {
    case FfiRendererAdapterType::Other:
        return Compositing::AdapterType::Other;
    case FfiRendererAdapterType::IntegratedGpu:
        return Compositing::AdapterType::IntegratedGPU;
    case FfiRendererAdapterType::DiscreteGpu:
        return Compositing::AdapterType::DiscreteGPU;
    case FfiRendererAdapterType::VirtualGpu:
        return Compositing::AdapterType::VirtualGPU;
    case FfiRendererAdapterType::Cpu:
        return Compositing::AdapterType::CPU;
    }
    VERIFY_NOT_REACHED();
}

ErrorOr<int> ladybird_main(Main::Arguments arguments)
{
#if !defined(AK_OS_WINDOWS)
    MUST(Core::System::signal(SIGPIPE, SIG_IGN));
#endif

    AK::set_rich_debug_enabled(true);

    StringView mach_server_name;
    StringView cache_path;
    StringView resource_root;
    bool wait_for_debugger = false;
    bool enable_test_mode = false;
    StringView platform_features;
    bool force_fontconfig = false;
    bool disable_sandbox = false;
    StringView gpu_device;

    int crash_report_fd = -1;
    StringView stats_log_directory;
    Core::ArgsParser args_parser;
    args_parser.add_option(stats_log_directory, "Directory for process statistics (JSON lines)", "stats-log-dir", 0, "path");
    args_parser.add_option(crash_report_fd, "Descriptor for anonymous crash diagnostics", "crash-report-fd", 0, "fd");
    args_parser.add_option(mach_server_name, "Mach server name", "mach-server-name", 0, "mach_server_name");
    args_parser.add_option(cache_path, "Path to the profile cache", "cache-path", 0, "path");
    args_parser.add_option(resource_root, "Path to the browser's resources", "resource-root", 0, "path");
    args_parser.add_option(wait_for_debugger, "Wait for debugger", "wait-for-debugger");
    args_parser.add_option(enable_test_mode, "Enable test mode", "test-mode");
    args_parser.add_option(platform_features, "The platform features the Browser decided this process may use", "platform-features", 0, "feature,...");
    args_parser.add_option(force_fontconfig, "Force using fontconfig for font loading", "force-fontconfig");
    args_parser.add_option(disable_sandbox, "Disable process sandboxing", "disable-sandbox");
    args_parser.add_option(gpu_device, "The GPU to paint on, as the presentation identifies it", "gpu-device", 0, "identity");
    StringView presentation_render_node;
    args_parser.add_option(presentation_render_node, "The presentation GPU's render node", "presentation-render-node", 0, "major:minor");
    StringView drm_format_modifiers;
    args_parser.add_option(drm_format_modifiers, "The DRM format modifiers the presentation can import from that GPU", "drm-format-modifiers", 0, "hex,...");
    bool use_software_wgpu_adapter = false;
    args_parser.add_option(use_software_wgpu_adapter, "With wgpu_painting, paint on the software adapter, which runs on the CPU", "wgpu-software-adapter");
    bool use_hardware_wgpu_adapter = false;
    args_parser.add_option(use_hardware_wgpu_adapter, "With wgpu_painting, paint on a GPU adapter also where GPU painting is off, as in tests", "wgpu-hardware-adapter");
    bool wgpu_self_check = false;
    args_parser.add_option(wgpu_self_check, "With wgpu_painting, check that wgpu still draws once the sandbox is in place", "wgpu-self-check");
    args_parser.parse(arguments);
    if (use_software_wgpu_adapter && use_hardware_wgpu_adapter)
        return Error::from_string_literal("--wgpu-software-adapter and --wgpu-hardware-adapter are mutually exclusive");

    auto stats_log = TRY(Core::StatsLog::create(stats_log_directory, "ladybird-gpu"sv));

    if (resource_root.is_empty())
        return Error::from_string_literal("--resource-root is required");

    PlatformFeatures::ProcessFeatures::initialize_for_current_process(TRY(PlatformFeatures::ProcessFeatures::from_string(PlatformFeatures::FeatureProcess::Compositor, platform_features)));
    auto const& features = PlatformFeatures::ProcessFeatures::the();

    Optional<Gfx::GpuDeviceIdentity> preferred_gpu_device;
    if (!gpu_device.is_empty()) {
        preferred_gpu_device = Gfx::GpuDeviceIdentity::from_string(gpu_device);
        if (!preferred_gpu_device.has_value())
            return Error::from_string_literal("Malformed GPU device identity");
    }

    if (!presentation_render_node.is_empty()) {
        auto node = Gfx::DrmRenderNode::from_string(presentation_render_node);
        if (!node.has_value())
            return Error::from_string_literal("Malformed presentation render node");
        Compositor::OpenGLContext::set_presentation_render_node(*node);
    }

    if (!drm_format_modifiers.is_empty()) {
        Vector<u64> modifiers;
        for (auto modifier : drm_format_modifiers.split_view(',')) {
            auto value = modifier.to_number<u64>(TrimWhitespace::No, 16);
            if (!value.has_value())
                return Error::from_string_literal("Malformed DRM format modifier");
            modifiers.append(*value);
        }
        Compositor::set_presentation_drm_format_modifiers(move(modifiers));
    }

#if defined(AK_OS_WINDOWS)
    if (auto crash_report = Core::take_inherited_handle("crash-report"sv); !crash_report.is_error()) {
        if (auto result = Core::CrashHandler::initialize(crash_report.value()); result.is_error())
            warnln("Could not install crash report handler: {}", result.error());
        (void)crash_report.release_value().release();
    }
#else
    if (crash_report_fd >= 0) {
        if (auto result = Core::CrashHandler::initialize(crash_report_fd); result.is_error())
            warnln("Could not install crash report handler: {}", result.error());
    }
#endif

    if (wait_for_debugger)
        Core::Process::wait_for_debugger_and_break();

    if (auto result = Core::Platform::adopt_foreground_application_task_role(); result.is_error())
        warnln("Could not adopt the foreground application task role: {}", result.error());
    if (auto result = Core::Platform::set_current_thread_qos(Core::Platform::ThreadQoS::UserInteractive); result.is_error())
        warnln("Could not set main thread QoS: {}", result.error());

    if (enable_test_mode)
        Compositor::use_test_font_rendering();

    Core::ResourceImplementation::install(make<Core::ResourceImplementationFile>(TRY(String::from_utf8(resource_root))));
    if (force_fontconfig)
        Compositor::set_font_rasterizer(Compositor::FontRasterizer::FreeType);

#if defined(AK_OS_LINUX)
    // NB: The GPU driver starts threads, and Landlock does not confine a thread that already runs. Seccomp covers every
    //     thread, so the rest of the sandbox can wait until the driver is done with the syscalls that only its setup uses.
    if (!disable_sandbox)
        TRY(Compositor::restrict_filesystem(resource_root));
#endif

    // Test results must not depend on which of Skia's raster pipelines the CPU that runs them gets.
    if (!enable_test_mode)
        Gfx::SkiaBackendContext::initialize_cpu_raster_for_this_cpu();

    Compositor::RustFFI::RendererGpuDevice* renderer_gpu_device = nullptr;
    ScopeGuard destroy_renderer_gpu_device = [&] {
        if (renderer_gpu_device)
            Compositor::RustFFI::compositor_renderer_gpu_device_destroy(renderer_gpu_device);
    };
    if (features.is_enabled(PlatformFeatures::Feature::WgpuPainting)) {
#if defined(USE_VULKAN) || defined(AK_OS_MACOS) || defined(USE_DIRECTX)
        auto preferred_renderer_device = preferred_gpu_device;
        auto preferred_device_identity = preferred_renderer_device.has_value() ? preferred_renderer_device->bytes.bytes() : ReadonlyBytes {};
        auto paints_on_software_adapter = use_software_wgpu_adapter || (!use_hardware_wgpu_adapter && !features.is_enabled(PlatformFeatures::Feature::GpuPainting));
#    ifdef AK_OS_MACOS
        // macOS has no software adapter, so tests paint on the GPU there.
        if (enable_test_mode && !use_software_wgpu_adapter)
            paints_on_software_adapter = false;
#    endif
        // Test mode and the software device keep them in shared memory.
        auto shares_frames_in_gpu_memory = features.is_enabled(PlatformFeatures::Feature::GpuPainting) && !enable_test_mode && !paints_on_software_adapter;
        renderer_gpu_device = Compositor::RustFFI::compositor_renderer_gpu_device_create(preferred_device_identity, paints_on_software_adapter, shares_frames_in_gpu_memory);
        // FIXME: Remove the host painter fallback once the renderer can replace it.
        if (!renderer_gpu_device && stats_log)
            stats_log->event("skia_paints_without_wgpu_device"sv, {});
#    ifdef USE_VULKAN_DMABUF_IMAGES
        Compositor::RustFFI::FfiRendererVulkanDevice renderer_vulkan_device {};
        if (renderer_gpu_device && Compositor::RustFFI::compositor_renderer_gpu_device_vulkan_device(renderer_gpu_device, &renderer_vulkan_device)) {
            if (Compositor::make_shared_gpu_backing_stores_on_renderer_device(renderer_vulkan_device))
                warnln("Compositor: Frames are presented from GPU memory of the wgpu device");
            else
                warnln("Compositor: The wgpu device cannot make images to share, so frames are presented from shared memory");
        }
        if (renderer_gpu_device && Compositor::RustFFI::compositor_renderer_gpu_device_vulkan_device_of_video_frames(renderer_gpu_device, &renderer_vulkan_device))
            Compositor::sample_video_surfaces_on_renderer_device(renderer_vulkan_device);
#    endif
#    ifdef USE_DIRECTX
        Compositor::RustFFI::FfiRendererDirect3DDevice renderer_direct3d_device {};
        if (renderer_gpu_device && Compositor::RustFFI::compositor_renderer_gpu_device_direct3d_device(renderer_gpu_device, &renderer_direct3d_device)) {
            Compositor::make_shared_gpu_backing_stores_on_renderer_device(renderer_direct3d_device);
            warnln("Compositor: Frames are presented from GPU memory of the wgpu device");
        }
#    endif
#    ifdef AK_OS_MACOS
        Compositor::RustFFI::FfiRendererMetalDevice renderer_metal_device {};
        if (renderer_gpu_device && Compositor::RustFFI::compositor_renderer_gpu_device_metal_device(renderer_gpu_device, &renderer_metal_device)) {
            Compositor::draw_stores_on_renderer_device(renderer_metal_device);
            warnln("Compositor: Frames are presented from IOSurfaces that the wgpu device draws into");
        }
        if (renderer_gpu_device && Compositor::RustFFI::compositor_renderer_gpu_device_metal_device_of_video_frames(renderer_gpu_device, &renderer_metal_device))
            Compositor::sample_video_surfaces_on_renderer_device(renderer_metal_device);
#    endif
#else
        warnln("Compositor: Painting through wgpu is not done on this platform yet, so the Compositor paints without it");
#endif
    }

    if (features.is_enabled(PlatformFeatures::Feature::GpuPainting) && !renderer_gpu_device)
        Gfx::SkiaBackendContext::initialize_gpu_backend(preferred_gpu_device);
    auto skia_backend_context = Gfx::SkiaBackendContext::the_main_thread_context();

#if defined(AK_OS_LINUX) && defined(USE_VULKAN)
    if (skia_backend_context) {
        auto const& context = skia_backend_context->vulkan_context();
        VkPhysicalDeviceProperties properties;
        vkGetPhysicalDeviceProperties(context.physical_device, &properties);
        auto name = StringView { properties.deviceName, strnlen(properties.deviceName, sizeof(properties.deviceName)) };
        auto device = ByteString::formatted("{} ({:04x}:{:04x}), preferred: {}", name, properties.vendorID, properties.deviceID, context.is_preferred_device);
        Core::CrashHandler::record_vulkan_device(device);
    } else if (!renderer_gpu_device) {
        Core::CrashHandler::record_vulkan_device("none (CPU painting)"sv);
    }
#endif

    auto& event_loop = Core::EventLoop::initialize_for_current_thread();
#ifdef AK_OS_MACOS
    if (auto result = Compositor::drain_main_dispatch_queue_in_event_loop(); result.is_error())
        warnln("Unable to drain the main dispatch queue, so HDR video will not show: {}", result.error());
#endif

    Core::CrashHandler::refresh_loaded_images();

    if (!disable_sandbox)
        TRY(Compositor::apply_sandbox(mach_server_name, cache_path, resource_root));

    Optional<Gfx::GpuDeviceIdentity> gpu_device_identity;
    Optional<Gfx::DrmRenderNode> gpu_render_node;
#ifdef USE_VULKAN_DMABUF_IMAGES
    // Hardware decoding only starts once the GPU it decodes on is named, which is only done when its frames can be imported.
    if (features.is_enabled(PlatformFeatures::Feature::YCbCrImport)) {
        if (skia_backend_context && skia_backend_context->vulkan_context().can_sample_through_ycbcr_conversion) {
            gpu_device_identity = skia_backend_context->vulkan_context().device_identity;
            gpu_render_node = skia_backend_context->vulkan_context().render_node;
            Compositor::allow_video_surface_import();
        } else if (auto const* renderer_vulkan_context = Compositor::vulkan_context_for_video_surfaces()) {
            gpu_device_identity = renderer_vulkan_context->device_identity;
            gpu_render_node = renderer_vulkan_context->render_node;
            Compositor::allow_video_surface_import();
        }
    }
#endif
#ifdef AK_OS_MACOS
    // Any GPU the Compositor paints with can sample an IOSurface, so importing one needs no device to be named.
    Compositor::allow_video_surface_import();
#endif
#ifdef USE_DIRECTX
    if (skia_backend_context && features.is_enabled(PlatformFeatures::Feature::Direct3DVideoImport)) {
        gpu_device_identity = Gfx::GpuDeviceIdentity::from_direct3d_adapter_luid(skia_backend_context->direct3d_context().adapter_luid());
        Compositor::allow_video_surface_import();
    }
#endif

    auto skia_painter = skia_backend_context ? Compositing::Painter::SkiaOnGPU : Compositing::Painter::SkiaOnCPU;
    auto client = TRY(IPC::take_over_accepted_client_from_system_server<Compositor::ConnectionFromClient>(
        mach_server_name, move(skia_backend_context), renderer_gpu_device, enable_test_mode));
    client->async_gpu_device_reported(move(gpu_device_identity), gpu_render_node);

    if (renderer_gpu_device) {
        Compositor::RustFFI::compositor_renderer_gpu_device_adapter_info(renderer_gpu_device, client.ptr(),
            [](void* context, ReadonlyBytes name, ReadonlyBytes backend, Compositor::RustFFI::FfiRendererAdapterType adapter_type, ReadonlyBytes driver, ReadonlyBytes driver_info) {
                auto& client = *static_cast<Compositor::ConnectionFromClient*>(context);
#if defined(AK_OS_LINUX) && defined(USE_VULKAN)
                Core::CrashHandler::record_vulkan_device(ByteString::formatted("{} (wgpu, {})", StringView { name }, StringView { driver }));
#endif
                client.async_painter_reported(Compositing::Painter::Wgpu, StringView { name }, StringView { backend },
                    adapter_type_from_rust(adapter_type), StringView { driver }, StringView { driver_info });
            });
    } else {
        client->async_painter_reported(skia_painter, ""sv, ""sv, Compositing::AdapterType::Other, ""sv, ""sv);
    }

    // The check runs again from the event loop, after the sandbox covers every thread.
    if (renderer_gpu_device && wgpu_self_check) {
        Core::deferred_invoke([renderer_gpu_device] {
            Compositor::RustFFI::compositor_renderer_gpu_device_self_check_in_sandbox(renderer_gpu_device);
        });
    }

    if (stats_log)
        stats_log->start_sampling([](JsonObject& values) {
            if (auto context = Gfx::SkiaBackendContext::the_main_thread_context())
                values.set("gpu.skia_resource_cache_bytes"sv, context->resource_cache_bytes());
        });

    return event_loop.exec();
}
