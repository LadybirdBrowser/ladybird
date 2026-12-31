import_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME videodecoderserver_service FEATURES allocator)
# The crate calls into the C++ media library, event loop and transports through their C interfaces.
target_link_libraries(videodecoderserver_service INTERFACE LibCore LibIPC LibMediaCodecs)
if (APPLE)
    # The VideoToolbox decoder calls the frameworks directly.
    target_link_libraries(videodecoderserver_service INTERFACE "-framework CoreMedia" "-framework CoreVideo" "-framework VideoToolbox")
endif()

add_executable(VideoDecoderServer main.cpp)

if (LINUX)
    target_sources(VideoDecoderServer PRIVATE SandboxLinux.cpp)
elseif (APPLE)
    target_sources(VideoDecoderServer PRIVATE SandboxMacOS.cpp)
endif()

target_include_directories(VideoDecoderServer PRIVATE ${LADYBIRD_SOURCE_DIR}/Services/)

target_link_libraries(VideoDecoderServer PRIVATE videodecoderserver_service LibCore LibGfx LibMain LibMediaCodecs LibPlatformFeatures LibSandbox)

if (WIN32)
    ladybird_windows_bin(VideoDecoderServer CONSOLE)
    ladybird_delay_load(VideoDecoderServer mfplat.dll)
endif()

set_target_properties(VideoDecoderServer PROPERTIES OUTPUT_NAME ladybird-video)
ladybird_sign_helper_process(VideoDecoderServer)

test_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME videodecoderserver_service DEPENDS LibMediaCodecs
    DELAY_LOAD mfplat.dll)
