ladybird_test_suite(AudioServer)

set(TEST_SOURCES
    TestAudioDeviceWatch.cpp
    TestCaptureActivity.cpp
    TestCaptureDevices.cpp
    TestPlatformPlaybackStream.cpp
    TestPlaybackStreamMixer.cpp
    TestRemoteRecordStream.cpp
)

target_sources(TestAudioServer PRIVATE ${TEST_SOURCES})
target_link_libraries(TestAudioServer PRIVATE audioserverservice LibAudio LibCore LibIPC LibThreading)

if (NOT WIN32)
    # The AudioServer that the unit tests of the Rust client of LibAudio play through. Cargo links it into their binary,
    # so it is a library.
    add_library(LibAudioTestSupport SHARED AudioServerTestHook.cpp)
    set_target_properties(LibAudioTestSupport PROPERTIES OUTPUT_NAME lagom-audiotestsupport)
    target_link_libraries(LibAudioTestSupport PRIVATE AK audioserverservice LibAudio LibCore LibIPC LibThreading)
    add_rust_test_dependencies(libaudio_rust LibAudioTestSupport LibCore)
    add_rust_test_dependencies(libmediaclient_rust LibAudioTestSupport)
    add_rust_test_dependencies(mediaserver_service LibAudioTestSupport)
endif()
