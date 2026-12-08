set(SOURCES
    ConnectionFromClient.cpp
    PlaybackSession.cpp
)

import_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME mediaserver_service FEATURES allocator)
test_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME mediaserver_service
    ENVIRONMENT "LADYBIRD_BUILD_DIRECTORY=${CMAKE_BINARY_DIR}" "LADYBIRD_LIBRARY_DIRECTORY=$<TARGET_FILE_DIR:LibMedia>")
# The unit tests call into the C++ decoders, and so link what the executable does.
add_dependencies(mediaserver_service-test LibCore LibIPC LibMedia LibMediaCodecs)
if (TARGET LibMediaTestSupport)
    add_dependencies(mediaserver_service-test LibMediaTestSupport)
endif()
if (TARGET LibAudioTestSupport)
    add_dependencies(mediaserver_service-test LibAudioTestSupport)
endif()

add_library(mediaserverservice STATIC ${SOURCES})
add_executable(MediaServer main.cpp)
# Nothing calls into the crate yet, so the executable waits for it to be built without linking it.
add_dependencies(MediaServer mediaserver_service-build)

if (LINUX)
    target_sources(MediaServer PRIVATE SandboxLinux.cpp)
elseif (APPLE)
    target_sources(MediaServer PRIVATE SandboxMacOS.cpp)
endif()

add_dependencies(mediaserverservice
    generate_MediaClientEndpoint.h
    generate_MediaServerEndpoint.h
)

target_include_directories(mediaserverservice PRIVATE ${CMAKE_CURRENT_BINARY_DIR}/../..)
target_include_directories(mediaserverservice PRIVATE ${LADYBIRD_SOURCE_DIR}/Services/)

target_link_libraries(MediaServer PRIVATE mediaserverservice LibCore LibMain LibMedia LibPlatformFeatures LibSandbox)
target_link_libraries(mediaserverservice PRIVATE LibAudio LibCore LibGfx LibIPC LibMedia LibMediaClient LibThreading)
target_link_libraries(MediaServer PRIVATE LibThreading)

if (WIN32)
    ladybird_windows_bin(MediaServer CONSOLE)
endif()

set_target_properties(MediaServer PROPERTIES OUTPUT_NAME ladybird-media)
ladybird_sign_helper_process(MediaServer)
