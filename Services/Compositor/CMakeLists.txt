set(SOURCES
    AnimatedImage.cpp
    BackingStoreFactory.cpp
    BitmapExport.cpp
    Canvas2DCommandPlayer.cpp
    CanvasHost.cpp
    ColorSpaceSkia.cpp
    CompositorState.cpp
    ContextRasterTargets.cpp
    DisplayListPlayerSkia.cpp
    DisplayListRasterCache.cpp
    DrawnResources.cpp
    FontSkia.cpp
    GainMapSkia.cpp
    GlyphMasks.cpp
    ConnectionFromClient.cpp
    ConnectionFromPresentation.cpp
    ConnectionFromWebContent.cpp
    OpenGLContext.cpp
    PaintingSurface.cpp
    PresentableSurface.cpp
    RenderClockConnection.cpp
    SkiaBackendContext.cpp
    SkiaUtils.cpp
    VideoFrameHolds.cpp
    VideoFrameSkia.cpp
    VSyncScheduler.cpp
)

set(GENERATED_SOURCES
    CompositorControlClientEndpoint.h
    CompositorControlServerEndpoint.h
    CompositorPresentationClientEndpoint.h
    CompositorPresentationServerEndpoint.h
    CompositorWebContentClientEndpoint.h
    CompositorWebContentServerEndpoint.h
    RenderClockClientEndpoint.h
    RenderClockServerEndpoint.h
)

import_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME compositor_core FEATURES allocator FFI_HEADER CompositorCoreRustFFI.h)
target_link_libraries(compositor_core INTERFACE LibGfx)
# The copy of libgfx_rust in the archive calls HarfBuzz, which it leaves to its users to link.
target_link_libraries(compositor_core INTERFACE $<LINK_ONLY:harfbuzz>)
test_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME compositor_core)

add_library(compositorservice STATIC ${SOURCES} ${GENERATED_SOURCES})
ladybird_generated_sources(compositorservice)

add_executable(Compositor main.cpp)

if (LINUX)
    target_sources(Compositor PRIVATE SandboxLinux.cpp)
elseif (APPLE)
    target_sources(Compositor PRIVATE SandboxMacOS.cpp)
endif()

target_include_directories(compositorservice PRIVATE ${CMAKE_CURRENT_BINARY_DIR}/../..)
target_include_directories(compositorservice PRIVATE ${LADYBIRD_SOURCE_DIR}/Services/)

target_link_libraries(Compositor PRIVATE compositorservice LibCore LibGfx LibMain LibPlatformFeatures LibSandbox)
# ANGLE must precede Skia so macOS GLES symbols bind to ANGLE rather than the
# OpenGL framework pulled in by Skia.
target_link_libraries(compositorservice PRIVATE LibCore LibGfx LibImageDecoderClient LibIPC LibMedia LibCompositing LibPlatformFeatures compositor_core harfbuzz ${ANGLE_TARGETS} skia)

if ((LINUX OR BSD) AND NOT BUILD_SHARED_LIBS)
    target_link_options(compositorservice INTERFACE LINKER:--allow-multiple-definition)
endif()

if (HAS_FONTCONFIG)
    target_link_libraries(compositorservice PRIVATE Fontconfig::Fontconfig)
    target_link_libraries(Compositor PRIVATE Fontconfig::Fontconfig)
endif()

if (HAS_DIRECTX)
    target_sources(compositorservice PRIVATE Direct3DCompletionFence.cpp)
endif()

# The same mask code builds on macOS and Windows for the fonts of fontconfig.
if ((LINUX AND HAS_FONTCONFIG) OR APPLE OR WIN32)
    find_package(Freetype REQUIRED)
    target_sources(compositorservice PRIVATE GlyphMasksColr.cpp GlyphMasksFreeType.cpp)
    target_link_libraries(compositorservice PRIVATE Freetype::Freetype)
endif()

if (HAS_VULKAN)
    target_sources(compositorservice PRIVATE SkiaVulkanMemoryAllocator.cpp)
    target_link_libraries(compositorservice PRIVATE Vulkan::Vulkan GPUOpen::VulkanMemoryAllocator)
endif()

if (USE_VULKAN_DMABUF_IMAGES)
    target_sources(compositorservice PRIVATE VideoFrameSkiaVulkan.cpp)
endif()

if (HAS_DIRECTX)
    target_sources(compositorservice PRIVATE VideoFrameSkiaDirect3D.cpp)
endif()

if (APPLE)
    target_sources(compositorservice PRIVATE GlyphMasksCoreText.cpp MainDispatchQueue.mm VideoFrameSkia.mm)
    target_link_libraries(compositorservice PUBLIC "-framework AVFoundation" "-framework CoreGraphics" "-framework CoreMedia" "-framework CoreText" "-framework CoreVideo" "-framework IOSurface" "-framework QuartzCore")
endif()

if (WIN32)
    target_sources(compositorservice PRIVATE GlyphMasksDirectWrite.cpp)
    target_link_libraries(compositorservice PRIVATE dwrite)
    target_link_libraries(compositorservice PRIVATE LibThreading dxgi)
    ladybird_windows_bin(Compositor CONSOLE)

    # wgpu loads DXC from the directory of the Compositor to compile the shaders of Direct3D 12. This version of DXC
    # signs the shaders itself, so it needs no dxil.dll.
    add_custom_command(TARGET Compositor POST_BUILD
        COMMAND ${CMAKE_COMMAND} -E copy_if_different "$<TARGET_FILE:Microsoft::DirectXShaderCompiler>" "$<TARGET_FILE_DIR:Compositor>"
    )
endif()

set_target_properties(Compositor PROPERTIES OUTPUT_NAME ladybird-gpu)
ladybird_sign_helper_process(Compositor)
