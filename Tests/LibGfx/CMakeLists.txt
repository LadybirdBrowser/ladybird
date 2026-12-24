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

list(APPEND TEST_SOURCES TestDecodedImageFrame.cpp TestShareableBitmap.cpp)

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

if (APPLE OR LINUX)
    list(APPEND TEST_SOURCES TestFontService.cpp)
endif()

if (HAS_FONTCONFIG)
    list(APPEND TEST_SOURCES
        TestFontconfigFallback.cpp
        TestFontconfigFamilies.cpp
        TestFontconfigMonospacedDefault.cpp
        TestFontconfigRendering.cpp
        TestFontconfigRules.cpp
    )
    target_link_libraries(TestLibGfx PRIVATE Fontconfig::Fontconfig)
    if (NOTO_EMOJI_FONT)
        add_dependencies(TestLibGfx ladybird_build_resource_files)
        set_property(SOURCE TestFontconfigFallback.cpp APPEND PROPERTY COMPILE_DEFINITIONS TEST_RESOURCE_ROOT="${CMAKE_BINARY_DIR}/${IN_BUILD_PREFIX}${CMAKE_INSTALL_DATADIR}/Lagom")
    endif()

    # This test replaces FcFontSort for its whole executable, so it is kept apart from the other tests.
    if (LINUX AND BUILD_SHARED_LIBS)
        ladybird_test(TestFontconfigFallbackCache.cpp LibGfx LIBS LibGfx Fontconfig::Fontconfig ${CMAKE_DL_LIBS})
        target_link_options(TestFontconfigFallbackCache PRIVATE LINKER:--export-dynamic-symbol=FcFontSort)
    endif()
endif()

target_sources(TestLibGfx PRIVATE ${TEST_SOURCES})
target_link_libraries(TestLibGfx PRIVATE LibGfx LibImageDecoders LibIPC LibThreading harfbuzz)
