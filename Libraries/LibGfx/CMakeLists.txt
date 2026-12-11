set(SOURCES
    AffineTransform.cpp
    Bitmap.cpp
    BitmapSequence.cpp
    CMYKBitmap.cpp
    Color.cpp
    ColorConversion.cpp
    ColorSpace.cpp
    Cursor.cpp
    Font/FaceDescription.cpp
    Font/Font.cpp
    Font/FontCatalog.cpp
    Font/FontDatabase.cpp
    Font/FontSupport.cpp
    Font/FontTable.cpp
    Font/FontVariationSettings.cpp
    Font/PathFontProvider.cpp
    Font/SharedFontProvider.cpp
    Font/SystemFallbackFonts.cpp
    Font/SystemFontMatcher.cpp
    Font/Typeface.cpp
    Font/WOFF/Loader.cpp
    Font/WOFF2/Loader.cpp
    FontCascadeList.cpp
    GainMap.cpp
    GlyphOutlines.cpp
    DrmRenderNode.cpp
    GpuDeviceIdentity.cpp
    LinuxDmaBufHandle.cpp
    DecodedImageFrame.cpp
    RustProcessState.cpp
    ImageFormats/JPEGWriter.cpp
    ImageFormats/PNGWriter.cpp
    Palette.cpp
    PathData.cpp
    Point.cpp
    Rect.cpp
    SharedImage.cpp
    SharedImageBuffer.cpp
    ShareableBitmap.cpp
    ShapeFeature.cpp
    Size.cpp
    SystemTheme.cpp
    TextLayout.cpp
    YUVData.cpp
)

if (APPLE)
    list(APPEND SOURCES Font/TypefaceCoreText.cpp MetalContext.mm VideoSurfaceImage.mm)
endif()

if (HAS_DIRECTX)
    list(APPEND SOURCES D3DSharedTexture.cpp Direct3DContext.cpp)
endif()

if (HAS_VULKAN)
    list(APPEND SOURCES ImportedYCbCrVulkanImage.cpp VulkanContext.cpp VulkanImage.cpp)
    if (USE_VULKAN_DMABUF_IMAGES)
        list(APPEND SOURCES GBMAllocation.cpp)
    endif()
endif()

if (HAS_FONTCONFIG)
    list(APPEND SOURCES Font/GlobalFontConfig.cpp Font/SystemFontMatcherFontconfig.cpp)
elseif (APPLE)
    list(APPEND SOURCES Font/SystemFontMatcherCoreText.cpp)
elseif (WIN32)
    list(APPEND SOURCES Font/SystemFontMatcherDirectWrite.cpp)
else()
    list(APPEND SOURCES Font/SystemFontMatcherNone.cpp)
endif()

compile_ipc(Point.ipc PointCodecs.h)
compile_ipc(Rect.ipc RectCodecs.h)
compile_ipc(Size.ipc SizeCodecs.h)

ladybird_lib(LibGfx gfx)

target_link_libraries(LibGfx PRIVATE LibCore LibCrypto LibFileSystem LibTextCodec LibIPC LibUnicode)

target_link_libraries(LibGfx PRIVATE JPEG::JPEG harfbuzz)

import_rust_crate(
    MANIFEST_PATH Rust/Cargo.toml
    CRATE_NAME libgfx_rust
    FEATURES allocator
    FFI_HEADER RustFFI.h
    KEEP_SYMBOLS ladybird_gfx_register_rust_crate_copy
)
# The crate calls HarfBuzz and leaves linking it to whatever links the crate, so that a process has one HarfBuzz. The
# imports of the crates that bundle a copy of this one link it too. They take the library alone, not the include
# directories of HarfBuzz, which only C++ that includes its headers needs.
target_link_libraries(libgfx_rust INTERFACE $<LINK_ONLY:harfbuzz>)
target_link_libraries(LibGfx PRIVATE libgfx_rust)

if (HAS_FONTCONFIG)
    target_link_libraries(LibGfx PRIVATE Fontconfig::Fontconfig)
endif()

if (APPLE)
    target_link_libraries(LibGfx PRIVATE "-framework Metal" "-framework Accelerate" "-framework CoreFoundation" "-framework CoreGraphics" "-framework CoreText")
    # VideoSurfaceImage.mm reads the limits of video frames from LibMediaCodecs/VocabularyRustFFI.h.
    add_dependencies(LibGfx libmedia_vocabulary_headers-ffi-headers)
endif()

if (HAS_DIRECTX)
    target_link_libraries(LibGfx PRIVATE d3d12 dxgi d3dcompiler)
    ladybird_delay_load(LibGfx d3d12.dll dxgi.dll)
endif()

if (WIN32)
    target_link_libraries(LibGfx PRIVATE dwrite)
    ladybird_delay_load(LibGfx dwrite.dll)
endif()

if (HAS_VULKAN)
    # Public LibGfx headers include <vulkan/vulkan.h>.
    target_link_libraries(LibGfx PUBLIC Vulkan::Headers)
    target_link_libraries(LibGfx PRIVATE Vulkan::Vulkan)

    if (USE_VULKAN_DMABUF_IMAGES)
        pkg_check_modules(LibDRM REQUIRED libdrm)
        target_include_directories(LibGfx PUBLIC ${LibDRM_INCLUDE_DIRS})
        target_link_libraries(LibGfx PRIVATE ${CMAKE_DL_LIBS})
    endif()
endif()
