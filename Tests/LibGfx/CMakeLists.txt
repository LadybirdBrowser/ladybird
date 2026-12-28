ladybird_test_suite(LibGfx)

set(TEST_SOURCES
    TestColor.cpp
    TestImageDecoder.cpp
    TestImageWriter.cpp
    TestRect.cpp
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

target_sources(TestLibGfx PRIVATE ${TEST_SOURCES})
target_link_libraries(TestLibGfx PRIVATE LibGfx LibImageDecoders LibIPC)

# The tests of the installed fonts, which have the font matcher and the C++ that the unit tests of libgfx_rust stand in for.
set(FONT_MATCHER_FEATURE "")
set(FONT_TEST_ENVIRONMENT "")
if (HAS_FONTCONFIG)
    set(FONT_MATCHER_FEATURE fontconfig)
    list(APPEND FONT_TEST_ENVIRONMENT "LADYBIRD_FONTCONFIG_LIBRARY=${Fontconfig_LIBRARY}")
    if (NOTO_EMOJI_FONT)
        list(APPEND FONT_TEST_ENVIRONMENT "LADYBIRD_NOTO_EMOJI_FONT=${NOTO_EMOJI_FONT}")
    endif()
elseif (APPLE)
    set(FONT_MATCHER_FEATURE core-text)
endif()
if (FONT_MATCHER_FEATURE)
    test_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME libgfx_font_tests IN libgfx_rust LINKS_AK
        FEATURES allocator ${FONT_MATCHER_FEATURE}
        ENVIRONMENT ${FONT_TEST_ENVIRONMENT}
        DEPENDS LibCore LibGfx LibIPC
        TESTS
            font_service
            fontconfig_fallback
            fontconfig_fallback_cache
            fontconfig_families
            fontconfig_monospaced_default
            fontconfig_rendering
            fontconfig_rules
            installed_fonts
            typeface_source
    )
endif()
