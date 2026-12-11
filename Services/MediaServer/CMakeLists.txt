import_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME mediaserver_service FEATURES allocator)
# The crate calls into the C++ decoders, event loop and transports through their C interfaces.
target_link_libraries(mediaserver_service INTERFACE LibCore LibIPC LibMediaCodecs)
if (APPLE)
    # The AudioToolbox decoder calls the framework directly.
    target_link_libraries(mediaserver_service INTERFACE "-framework AudioToolbox")
endif()
test_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME mediaserver_service
    ENVIRONMENT "LADYBIRD_BUILD_DIRECTORY=${CMAKE_BINARY_DIR}" "LADYBIRD_LIBRARY_DIRECTORY=$<TARGET_FILE_DIR:LibMediaCodecs>"
        "LADYBIRD_BUNDLED_LIBAVCODEC=${LADYBIRD_BUNDLED_AVCODEC_SONAME}")
# The unit tests call into the C++ decoders, and so link what the executable does.
add_dependencies(mediaserver_service-test LibCore LibIPC LibMediaCodecs)
if (TARGET LibMediaTestSupport)
    add_dependencies(mediaserver_service-test LibMediaTestSupport)
endif()
if (TARGET LibAudioTestSupport)
    add_dependencies(mediaserver_service-test LibAudioTestSupport)
endif()

add_executable(MediaServer main.cpp)

if (LINUX)
    target_sources(MediaServer PRIVATE SandboxLinux.cpp)
elseif (APPLE)
    target_sources(MediaServer PRIVATE SandboxMacOS.cpp)
endif()

target_include_directories(MediaServer PRIVATE ${LADYBIRD_SOURCE_DIR}/Services/)

target_link_libraries(MediaServer PRIVATE mediaserver_service LibCore LibMain LibMediaCodecs LibPlatformFeatures LibSandbox)

if (WIN32)
    ladybird_windows_bin(MediaServer CONSOLE)
endif()

set_target_properties(MediaServer PROPERTIES OUTPUT_NAME ladybird-media)
ladybird_sign_helper_process(MediaServer)
