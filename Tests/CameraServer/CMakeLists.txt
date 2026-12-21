ladybird_test_suite(CameraServer)

set(TEST_SOURCES
    TestCameraStreams.cpp
    TestCaptureSession.cpp
    TestDeviceList.cpp
    TestFrameConversion.cpp
    TestPictureScaler.cpp
)

target_sources(TestCameraServer PRIVATE ${TEST_SOURCES})
target_link_libraries(TestCameraServer PRIVATE cameraserverservice LibCamera LibCore LibIPC LibThreading)
# The test reads a stream's pictures as MediaServer does.
add_dependencies(TestCameraServer generate_PictureFeedClientEndpoint.h generate_PictureFeedServerEndpoint.h)

if (APPLE)
    target_sources(TestCameraServer PRIVATE TestCameraDiscoveryMacOS.mm)
    target_link_libraries(TestCameraServer PRIVATE "-framework AVFoundation" "-framework Foundation")
endif()
