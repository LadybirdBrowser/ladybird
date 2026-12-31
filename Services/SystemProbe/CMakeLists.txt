set(SOURCES
    main.cpp
    OpenSSLDescription.cpp
)

if (HAS_DIRECTX)
    list(APPEND SOURCES Direct3DDescription.cpp)
endif()

if (HAS_VULKAN)
    list(APPEND SOURCES VulkanDescription.cpp)
endif()

if (USE_VULKAN_DMABUF_IMAGES)
    list(APPEND SOURCES VulkanVideoDescription.cpp)
endif()

# The builds that describe an FFmpeg: those that decode through Vulkan, and those that can use the system's.
if (USE_VULKAN_DMABUF_IMAGES OR (LINUX AND NOT ANDROID))
    set(SYSTEM_PROBE_DESCRIBES_FFMPEG ON)
    list(APPEND SOURCES FFmpegDescription.cpp)
endif()

if (USE_VAAPI)
    list(APPEND SOURCES VAAPIDescription.cpp)
endif()

add_executable(SystemProbe ${SOURCES})

target_include_directories(SystemProbe PRIVATE ${LADYBIRD_SOURCE_DIR}/Services/)
target_link_libraries(SystemProbe PRIVATE LibCore LibGfx LibMain LibPlatformFeatures CURL::libcurl OpenSSL::Crypto)
if (HAS_DIRECTX)
    target_link_libraries(SystemProbe PRIVATE dxguid)
endif()
if (HAS_VULKAN)
    target_link_libraries(SystemProbe PRIVATE Vulkan::Vulkan)
endif()
if (SYSTEM_PROBE_DESCRIBES_FFMPEG)
    target_link_libraries(SystemProbe PRIVATE LibMediaCodecs)
endif()

if (WIN32)
    ladybird_windows_bin(SystemProbe CONSOLE)
endif()

set_target_properties(SystemProbe PROPERTIES OUTPUT_NAME ladybird-probe)
ladybird_sign_helper_process(SystemProbe)
