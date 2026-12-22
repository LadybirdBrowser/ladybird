set(SOURCES
    CameraBackend.cpp
    CaptureSession.cpp
    ControlConnection.cpp
    ServerConnection.cpp
    SyntheticCameraBackend.cpp
    Tabs.cpp
)

add_library(cameraserverservice STATIC ${SOURCES})
add_executable(CameraServer main.cpp)

if (LINUX)
    target_sources(CameraServer PRIVATE SandboxLinux.cpp)
elseif (APPLE)
    target_sources(CameraServer PRIVATE SandboxMacOS.cpp)
endif()

add_dependencies(cameraserverservice
    generate_CameraServerControlClientEndpoint.h
    generate_CameraServerControlEndpoint.h
)

target_include_directories(cameraserverservice PRIVATE ${CMAKE_CURRENT_BINARY_DIR}/../..)
target_include_directories(cameraserverservice PRIVATE ${LADYBIRD_SOURCE_DIR}/Services/)

target_link_libraries(CameraServer PRIVATE cameraserverservice LibCamera LibCore LibMain LibSandbox LibThreading)

import_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME cameraserver_service FEATURES allocator FFI_HEADER RustFFI.h)
# The crate calls into the C++ event loop and transports through their C interfaces, and converts and scales the
# camera's pixels with libyuv. It leaves out the codecs, which would load FFmpeg at startup.
target_link_libraries(cameraserver_service INTERFACE LibCore LibIPC yuv)
if (WIN32)
    # The linker here also resolves what only unreached code names, and libmedia_rust names some symbols of the codecs.
    # They load on their first call, so never.
    target_link_libraries(cameraserver_service INTERFACE LibMediaCodecs)
    ladybird_delay_load(CameraServer "$<TARGET_FILE_NAME:LibMediaCodecs>")
endif()
test_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME cameraserver_service
    ENVIRONMENT "LADYBIRD_BUILD_DIRECTORY=${CMAKE_BINARY_DIR}" "LADYBIRD_LIBRARY_DIRECTORY=$<TARGET_LINKER_FILE_DIR:LibCore>"
        "LADYBIRD_LIBYUV_LIBRARY=$<TARGET_LINKER_FILE:yuv>")
add_dependencies(cameraserver_service-test LibCore LibIPC)

target_link_libraries(cameraserverservice PRIVATE LibCamera LibCore LibIPC LibThreading cameraserver_service)

# The platform backends: the only code in the tree that opens a camera.
if (APPLE)
    target_sources(cameraserverservice PRIVATE AVFoundationCameraBackend.mm)
    set_source_files_properties(AVFoundationCameraBackend.mm PROPERTIES COMPILE_FLAGS "-fobjc-arc")
    target_compile_definitions(cameraserverservice PRIVATE CAMERASERVER_PLATFORM_BACKEND=1)
    target_link_libraries(cameraserverservice PRIVATE "-framework AVFoundation" "-framework CoreMedia" "-framework CoreVideo" "-framework Foundation")
elseif (WIN32)
    target_sources(cameraserverservice PRIVATE
        DirectShowCamera.cpp
        MediaFoundationCamera.cpp
        WindowsCameraBackend.cpp
    )
    target_compile_definitions(cameraserverservice PRIVATE CAMERASERVER_PLATFORM_BACKEND=1)
    target_link_libraries(cameraserverservice PRIVATE cfgmgr32 mf mfplat mfreadwrite ole32 oleaut32)
    ladybird_delay_load(CameraServer mf.dll mfplat.dll mfreadwrite.dll)
else()
    if (LINUX AND NOT ANDROID)
        pkg_check_modules(PIPEWIRE REQUIRED IMPORTED_TARGET libpipewire-0.3)
    else()
        pkg_check_modules(PIPEWIRE IMPORTED_TARGET libpipewire-0.3)
    endif()

    if (PIPEWIRE_FOUND)
        target_sources(cameraserverservice PRIVATE PipeWireCameraBackend.cpp)
        target_compile_definitions(cameraserverservice PRIVATE CAMERASERVER_PLATFORM_BACKEND=1)
        target_link_libraries(cameraserverservice PRIVATE PkgConfig::PIPEWIRE)
    else()
        message(WARNING "No camera backend available")
    endif()
endif()

if (WIN32)
    ladybird_windows_bin(CameraServer CONSOLE)
endif()

set_target_properties(CameraServer PROPERTIES OUTPUT_NAME ladybird-camera)
ladybird_sign_helper_process(CameraServer ENTITLEMENTS com.apple.security.device.camera)
