import_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME mediaserver_service FEATURES allocator)
# The crate calls into the C++ decoders, event loop and transports through their C interfaces.
target_link_libraries(mediaserver_service INTERFACE LibCore LibIPC LibMediaCodecs)
if (APPLE)
    # The AudioToolbox decoder calls the framework directly.
    target_link_libraries(mediaserver_service INTERFACE "-framework AudioToolbox")
endif()
# NB: On Windows, where cargo test builds the tests apart, as the libraries are built.
set(mediaserver_test_environment "")
if (WIN32)
    set(mediaserver_test_environment ENVIRONMENT "LADYBIRD_LINKS_AK=1")
endif()
test_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME mediaserver_service FEATURES test-support DEPENDS LibAudio
    DELAY_LOAD mfplat.dll ${mediaserver_test_environment})
# The unit tests call into the C++ decoders, and so link what the executable does.
add_rust_test_dependencies(mediaserver_service LibCore LibIPC LibMediaCodecs)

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
    ladybird_delay_load(MediaServer mfplat.dll)
endif()

set_target_properties(MediaServer PROPERTIES OUTPUT_NAME ladybird-media)
ladybird_sign_helper_process(MediaServer)
