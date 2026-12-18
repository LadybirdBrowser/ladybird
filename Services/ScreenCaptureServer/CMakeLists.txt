import_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME screencaptureserver_service FEATURES allocator)
add_executable(ScreenCaptureServer main.cpp)

# The helper uses libmedia_rust's picture feed directly. Only the event loop and IPC need their C++ libraries.
target_link_libraries(screencaptureserver_service INTERFACE LibCore LibIPC yuv)
if (WIN32)
    # As in CameraServer, the linker resolves even the unused codec symbols in libmedia_rust.
    target_link_libraries(screencaptureserver_service INTERFACE LibMediaCodecs)
    ladybird_delay_load(ScreenCaptureServer "$<TARGET_FILE_NAME:LibMediaCodecs>")
endif()

test_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME screencaptureserver_service
    ENVIRONMENT "LADYBIRD_BUILD_DIRECTORY=${CMAKE_BINARY_DIR}" "LADYBIRD_LIBRARY_DIRECTORY=$<TARGET_LINKER_FILE_DIR:LibCore>"
        "LADYBIRD_LIBYUV_LIBRARY=$<TARGET_LINKER_FILE:yuv>")
add_dependencies(screencaptureserver_service-test LibCore LibIPC)

if (LINUX)
    target_sources(ScreenCaptureServer PRIVATE SandboxLinux.cpp)
elseif (APPLE)
    target_sources(ScreenCaptureServer PRIVATE SandboxMacOS.cpp)
endif()

target_include_directories(ScreenCaptureServer PRIVATE ${LADYBIRD_SOURCE_DIR}/Services/)

target_link_libraries(ScreenCaptureServer PRIVATE screencaptureserver_service LibCore LibMain LibSandbox)

if (WIN32)
    ladybird_windows_bin(ScreenCaptureServer CONSOLE)
endif()

set_target_properties(ScreenCaptureServer PROPERTIES OUTPUT_NAME ladybird-screen)
ladybird_sign_helper_process(ScreenCaptureServer)
