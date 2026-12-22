ladybird_test_suite(LibGfx)

set(TEST_SOURCES
    TestColor.cpp
    TestFont.cpp
    TestImageDecoder.cpp
    TestImageWriter.cpp
    TestRect.cpp
    TestWOFF.cpp
    TestWOFF2.cpp
    TestYUVData.cpp
)

list(APPEND TEST_SOURCES TestBitmapSequence.cpp TestShareableBitmap.cpp)

if (HAS_VULKAN)
    list(APPEND TEST_SOURCES TestVulkanContext.cpp)
    target_link_libraries(TestLibGfx PRIVATE Vulkan::Vulkan)
endif()

if (USE_VULKAN_DMABUF_IMAGES)
    list(APPEND TEST_SOURCES TestDrmRenderNode.cpp TestLinuxDmaBufFormat.cpp)
endif()

# Imports images through IOSurfaces, and drives Metal, which only macOS has.
if (APPLE)
    list(APPEND TEST_SOURCES TestMetalContext.cpp TestSharedImageBuffer.cpp)
endif()

# Opens the LibGfx and LibWeb shared libraries by name to reach their copies of the Rust graphics crate.
if (BUILD_SHARED_LIBS AND (APPLE OR LINUX))
    list(APPEND TEST_SOURCES TestRustCrateCopies.cpp)
    target_link_libraries(TestLibGfx PRIVATE LibWeb)
    # LibWeb's initial-exec thread-locals need static TLS, which glibc has only a small surplus of for dlopen(). No symbol
    # here keeps LibWeb linked, so the linker would drop it and leave it to the dlopen() in the test. Opening a library
    # the program has loaded already gives the same handle.
    if (LINUX)
        target_link_options(TestLibGfx PRIVATE LINKER:--no-as-needed)
    endif()
endif()

target_sources(TestLibGfx PRIVATE ${TEST_SOURCES})
target_link_libraries(TestLibGfx PRIVATE LibGfx LibImageDecoders LibIPC LibThreading harfbuzz)

# This test takes the installed fonts of its process from a font service.
if (APPLE OR LINUX)
    ladybird_test(TestFontService.cpp LibGfx LIBS LibGfx LibIPC LibThreading)
endif()

# These tests install their own process-wide Fontconfig configuration.
if (HAS_FONTCONFIG)
    ladybird_test(TestFontconfigFallback.cpp LibGfx LIBS LibGfx LibIPC Fontconfig::Fontconfig)
    if (LINUX AND BUILD_SHARED_LIBS)
        ladybird_test(TestFontconfigFallbackCache.cpp LibGfx LIBS LibGfx Fontconfig::Fontconfig ${CMAKE_DL_LIBS})
        target_link_options(TestFontconfigFallbackCache PRIVATE LINKER:--export-dynamic-symbol=FcFontSort)
    endif()
    if (NOTO_EMOJI_FONT)
        add_dependencies(TestFontconfigFallback ladybird_build_resource_files)
        target_compile_definitions(TestFontconfigFallback PRIVATE TEST_RESOURCE_ROOT="${CMAKE_BINARY_DIR}/${IN_BUILD_PREFIX}${CMAKE_INSTALL_DATADIR}/Lagom")
    endif()
    ladybird_test(TestFontconfigFamilies.cpp LibGfx LIBS LibGfx Fontconfig::Fontconfig)
    ladybird_test(TestFontconfigMonospacedDefault.cpp LibGfx LIBS LibGfx Fontconfig::Fontconfig)
    ladybird_test(TestFontconfigRendering.cpp LibGfx LIBS LibGfx Fontconfig::Fontconfig)
    ladybird_test(TestFontconfigRules.cpp LibGfx LIBS LibGfx Fontconfig::Fontconfig)
endif()
