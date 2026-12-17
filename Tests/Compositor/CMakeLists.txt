ladybird_test_suite(Compositor)

set(TEST_SOURCES
    TestAnimatedImage.cpp
    TestBitmapExport.cpp
    TestCanvas2DDrawImage.cpp
    TestCanvasSurfaceRegistry.cpp
    TestOpenGLContext.cpp
    TestVideoFrameHolds.cpp
    TestVSyncScheduler.cpp
)

# These drive Skia directly, and the compositor keeps its Skia dependency private.
list(APPEND TEST_SOURCES
    TestForceDarkImageFilter.cpp
    TestPaintingSurface.cpp
    TestYUVData.cpp
)

if (APPLE)
    list(APPEND TEST_SOURCES TestVideoSurfaceImage.mm)
    target_link_libraries(TestCompositor PRIVATE "-framework CoreVideo")
endif()

# Draws what a hardware decoder decodes onto surfaces.
if (LINUX AND USE_VULKAN_DMABUF_IMAGES)
    list(APPEND TEST_SOURCES TestVulkanVideoFrameAlpha.cpp)
endif()

target_sources(TestCompositor PRIVATE ${TEST_SOURCES})
target_link_libraries(TestCompositor PRIVATE compositorservice LibCompositing LibGfx ${ANGLE_TARGETS} skia)
if ("TestVulkanVideoFrameAlpha.cpp" IN_LIST TEST_SOURCES)
    target_link_libraries(TestCompositor PRIVATE LibMedia LibMediaCodecs LibPlatformFeatures Vulkan::Vulkan libmedia_test_demuxer)
endif()
