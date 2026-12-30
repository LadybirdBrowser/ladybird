ladybird_test_suite(CameraServer)

set(TEST_SOURCES
    TestCameraStreams.cpp
    TestDeviceList.cpp
)

# The test reads a stream's pictures as MediaServer does.
compile_ipc(../../Libraries/LibMedia/PictureFeedClient.ipc PictureFeedClientEndpoint.h)
compile_ipc(../../Libraries/LibMedia/PictureFeedServer.ipc PictureFeedServerEndpoint.h)
list(APPEND TEST_SOURCES
    "${CMAKE_CURRENT_BINARY_DIR}/PictureFeedClientEndpoint.cpp"
    "${CMAKE_CURRENT_BINARY_DIR}/PictureFeedServerEndpoint.cpp"
)

target_sources(TestCameraServer PRIVATE ${TEST_SOURCES})
target_include_directories(TestCameraServer PRIVATE ${CMAKE_CURRENT_BINARY_DIR})
target_link_libraries(TestCameraServer PRIVATE cameraserverservice LibCamera LibCore LibIPC LibThreading)
add_dependencies(TestCameraServer generate_PictureFeedClientEndpoint.h generate_PictureFeedServerEndpoint.h)

if (LINUX AND NOT ANDROID)
    pkg_check_modules(PIPEWIRE REQUIRED IMPORTED_TARGET libpipewire-0.3)
    target_sources(TestCameraServer PRIVATE TestPipeWirePreload.cpp)
    target_link_libraries(TestCameraServer PRIVATE PkgConfig::PIPEWIRE)
    target_link_options(TestCameraServer PRIVATE "LINKER:--wrap=pw_context_new")
endif()

if (APPLE)
    target_sources(TestCameraServer PRIVATE TestCameraDiscoveryMacOS.mm)
    target_link_libraries(TestCameraServer PRIVATE "-framework AVFoundation" "-framework Foundation")
endif()
