# The header of the vocabulary that libmedia_rust defines and C++ shares, LibMediaCodecs/VocabularyRustFFI.h. A crate of
# its own writes it, so that the C++ that includes it waits for the header alone, not for libmedia_rust.
generate_rust_ffi_headers(
    MANIFEST_PATH ../LibMedia/Rust/vocabulary_headers/Cargo.toml
    CRATE_NAME libmedia_vocabulary_headers
    FFI_OUTPUT_DIR ${CMAKE_BINARY_DIR}/Libraries
    FFI_HEADERS LibMediaCodecs/VocabularyRustFFI.h
)

set(SOURCES
    AudioDiscardIntervals.cpp
    CodecParameters.cpp
    Codecs/AAC.cpp
    Codecs/AV1.cpp
    Codecs/DolbyVision.cpp
    Codecs/H264.cpp
    Codecs/H265.cpp
    Codecs/HDR10Plus.cpp
    Codecs/MPEG4Audio.cpp
    Codecs/StreamFormatTracker.cpp
    Codecs/SupplementalEnhancementInformation.cpp
    Codecs/VideoBitstreamMetadataTracker.cpp
    Codecs/VP8.cpp
    Codecs/VP9.cpp
    Color/CodingIndependentCodePoints.cpp
    Color/ColorMetadata.cpp
    DecoderCapabilities.cpp
    DecoderError.cpp
    DecoderFFI.cpp
    DecoderRegistrations.cpp
    DecoderRegistrationsFFI.cpp
    FFmpeg/FFmpegAudioConverter.cpp
    FFmpeg/FFmpegAudioConverterFFI.cpp
    FFmpeg/FFmpegAudioDecoder.cpp
    FFmpeg/FFmpegAudioEncoder.cpp
    FFmpeg/FFmpegChannelLayout.cpp
    FFmpeg/FFmpegDecoderShim.cpp
    FFmpeg/FFmpegFunctions.cpp
    FFmpeg/FFmpegHelpers.cpp
    FFmpeg/FFmpegVideoDecoder.cpp
    FFmpeg/FFmpegVideoEncoder.cpp
    FFmpeg/MallocTuning.cpp
    FFmpeg/VideoFramesAwaitingOutput.cpp
    GpuDeviceFailure.cpp
    HardwareVideoDecoders.cpp
    I420Picture.cpp
    RustProcessState.cpp
    VideoBitstreamMetadata.cpp
    VideoDecoderRegistry.cpp
    VideoDecoderServerConnection.cpp
    VideoFrame.cpp
    VideoFrameMetadata.cpp
    VideoFramePool.cpp
    VideoSurface.cpp
)

if (LINUX)
    list(APPEND SOURCES
        FFmpeg/SystemFFmpeg.cpp
    )
endif()

if (APPLE)
    list(APPEND SOURCES
        AudioToolbox/CoreAudioChannelLayoutFFI.cpp
        VideoToolbox/VideoToolboxVideoDecoder.mm
    )
endif()

if (WIN32)
    list(APPEND SOURCES
        Direct3D12/D3D12VideoDevice.cpp
        FFmpeg/FFmpegD3D12VAVideoDecoder.cpp
        FFmpeg/FFmpegHardwareVideoDecoder.cpp
        WindowsMediaFoundation/WindowsMediaFoundation.cpp
        WindowsMediaFoundation/WindowsMediaFoundationAudioDecoder.cpp
        WindowsMediaFoundation/WindowsMediaFoundationVideoDecoder.cpp
    )
endif()

if (USE_VULKAN_DMABUF_IMAGES)
    list(APPEND SOURCES
        FFmpeg/FFmpegHardwareVideoDecoder.cpp
        FFmpeg/FFmpegVulkanVideoDecoder.cpp
        FFmpeg/FFmpegVulkanVideoDecoderImplementation.cpp
        Vulkan/VulkanExportableImagePool.cpp
        Vulkan/VulkanVideoDevice.cpp
    )
endif()

if (USE_VAAPI)
    list(APPEND SOURCES
        FFmpeg/FFmpegVAAPIVideoDecoder.cpp
        FFmpeg/FFmpegVAAPIVideoDecoderImplementation.cpp
        VAAPI/VAAPIDisplay.cpp
    )
endif()

# The hardware decoders reach into FFmpeg's structs, so the code that does is also compiled against the headers
# of each other FFmpeg release, to decode with a system FFmpeg of that version.
set(SYSTEM_FFMPEG_HEADER_MAJORS "")
if (LINUX AND NOT ANDROID AND USE_VULKAN_DMABUF_IMAGES)
    include(system_ffmpeg_headers)
endif()
foreach(major IN LISTS SYSTEM_FFMPEG_HEADER_MAJORS)
    set(objects LibMediaCodecsForLibAVCodec${major})
    add_library(${objects} OBJECT
        FFmpeg/FFmpegFunctions.cpp
        FFmpeg/FFmpegHardwareVideoDecoder.cpp
        FFmpeg/FFmpegHelpers.cpp
        FFmpeg/FFmpegVulkanVideoDecoderImplementation.cpp
    )
    if (USE_VAAPI)
        target_sources(${objects} PRIVATE FFmpeg/FFmpegVAAPIVideoDecoderImplementation.cpp)
        target_include_directories(${objects} SYSTEM PRIVATE $<TARGET_PROPERTY:PkgConfig::LIBVA,INTERFACE_INCLUDE_DIRECTORIES>)
    endif()
    ladybird_library_setup(${objects})
    add_dependencies(${objects} libmedia_vocabulary_headers-ffi-headers)
    target_compile_definitions(${objects} PRIVATE LADYBIRD_SYSTEM_FFMPEG_NAMESPACE=AVCodec${major} LibMediaCodecs_EXPORTS)
    set_target_properties(${objects} PROPERTIES DEFINE_SYMBOL LibMediaCodecs_EXPORTS)
    target_include_directories(${objects} SYSTEM BEFORE PRIVATE "${SYSTEM_FFMPEG_${major}_INCLUDE_DIRECTORY}")
    target_compile_options(${objects} PRIVATE -fvisibility=hidden)
    target_link_libraries(${objects} PRIVATE LibCore LibGfx LibIPC LibPlatformFeatures LibThreading LibAudio Vulkan::Vulkan)
    list(APPEND SOURCES $<TARGET_OBJECTS:${objects}>)
endforeach()

set(GENERATED_SOURCES
    VideoDecoderClientEndpoint.h
    VideoDecoderServerEndpoint.h
    ../../Services/VideoDecoderServer/VideoDecoderServerControlClientEndpoint.h
    ../../Services/VideoDecoderServer/VideoDecoderServerControlEndpoint.h
)

compile_ipc(VideoDecoderClient.ipc VideoDecoderClientEndpoint.h)
compile_ipc(VideoDecoderServer.ipc VideoDecoderServerEndpoint.h)
compile_ipc(../../Services/VideoDecoderServer/VideoDecoderServerControl.ipc ../../Services/VideoDecoderServer/VideoDecoderServerControlEndpoint.h)
compile_ipc(../../Services/VideoDecoderServer/VideoDecoderServerControlClient.ipc ../../Services/VideoDecoderServer/VideoDecoderServerControlClientEndpoint.h)

ladybird_lib(LibMediaCodecs mediacodecs EXPLICIT_SYMBOL_EXPORT)
add_dependencies(LibMediaCodecs libmedia_vocabulary_headers-ffi-headers)
target_link_libraries(LibMediaCodecs PRIVATE LibAudio LibCore LibGfx LibIPC LibPlatformFeatures LibThreading)

# The decoders that the MediaServer and the VideoDecoderServer share are the crate, which their archives hold.
test_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME libmediadecoders_rust
    ENVIRONMENT "LADYBIRD_BUILD_DIRECTORY=${CMAKE_BINARY_DIR}" "LADYBIRD_LIBRARY_DIRECTORY=$<TARGET_LINKER_FILE_DIR:LibMediaCodecs>"
        "LADYBIRD_BUNDLED_LIBAVCODEC=${LADYBIRD_BUNDLED_AVCODEC_SONAME}")
# The unit tests call into LibMediaCodecs' C interfaces, and so link it.
add_dependencies(libmediadecoders_rust-test LibCore LibIPC LibMediaCodecs)

if (ANDROID)
    target_include_directories(LibMediaCodecs PRIVATE ${FFMPEG_INCLUDE_DIRS})
    target_link_directories(LibMediaCodecs PRIVATE ${FFMPEG_LIBRARY_DIRS})
    target_link_libraries(LibMediaCodecs PRIVATE ${FFMPEG_LIBRARIES})
elseif (LINUX)
    # A system FFmpeg may be loaded beside the bundled one, so the bundled one is loaded with RTLD_LOCAL rather than
    # linked, which keeps its symbols from taking the place of the system one's.
    ladybird_use_bundled_ffmpeg_headers(LibMediaCodecs)
    target_compile_definitions(LibMediaCodecs PRIVATE
        LADYBIRD_BUNDLED_LIBAVCODEC="${LADYBIRD_BUNDLED_AVCODEC_SONAME}"
        LADYBIRD_BUNDLED_LIBSWRESAMPLE="${LADYBIRD_BUNDLED_LIBSWRESAMPLE_SONAME}"
    )
else()
    target_link_libraries(LibMediaCodecs PRIVATE PkgConfig::AVCODEC PkgConfig::AVUTIL PkgConfig::LIBSWRESAMPLE)
endif()

if (LINUX)
    target_link_libraries(LibMediaCodecs PRIVATE ${CMAKE_DL_LIBS})
endif()

if (APPLE)
    target_link_libraries(LibMediaCodecs PRIVATE "-framework AudioToolbox" "-framework VideoToolbox" "-framework CoreMedia" "-framework CoreVideo")
endif()

if (WIN32)
    target_link_libraries(LibMediaCodecs PRIVATE dxguid mfplat mfuuid)
    ladybird_delay_load(LibMediaCodecs ole32.dll)
endif()

# libva is loaded at runtime, rather than linked, so only its headers are used.
if (USE_VAAPI)
    target_include_directories(LibMediaCodecs SYSTEM PRIVATE $<TARGET_PROPERTY:PkgConfig::LIBVA,INTERFACE_INCLUDE_DIRECTORIES>)
endif()

if (USE_VULKAN_DMABUF_IMAGES)
    target_link_libraries(LibMediaCodecs PRIVATE Vulkan::Vulkan)

    set(system_ffmpeg_header_majors "")
    foreach(major IN LISTS SYSTEM_FFMPEG_HEADER_MAJORS)
        string(APPEND system_ffmpeg_header_majors " F(${major})")
    endforeach()
    file(CONFIGURE OUTPUT SystemFFmpegHeaderMajors.h CONTENT "#pragma once\n\n#define ENUMERATE_SYSTEM_FFMPEG_HEADER_MAJORS(F)${system_ffmpeg_header_majors}\n" @ONLY)
endif()
