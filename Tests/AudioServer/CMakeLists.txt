ladybird_test_suite(AudioServer)

set(TEST_SOURCES
    TestCaptureActivity.cpp
    TestCaptureDevices.cpp
    TestPlatformPlaybackStream.cpp
    TestPlaybackStreamMixer.cpp
    TestRemotePlaybackStream.cpp
    TestRemoteRecordStream.cpp
)

target_sources(TestAudioServer PRIVATE ${TEST_SOURCES})
target_link_libraries(TestAudioServer PRIVATE audioserverservice LibAudio LibCore LibIPC LibMedia LibThreading)

if (NOT WIN32)
    # The AudioServer that the unit tests of the Rust client of LibAudio play through. Cargo links it into their binary,
    # so it is a library.
    add_library(LibAudioTestSupport SHARED AudioServerTestHook.cpp)
    set_target_properties(LibAudioTestSupport PROPERTIES OUTPUT_NAME lagom-audiotestsupport)
    target_link_libraries(LibAudioTestSupport PRIVATE AK audioserverservice LibAudio LibCore LibIPC LibThreading)
    if (TARGET libaudio_rust-test)
        add_dependencies(libaudio_rust-test LibAudioTestSupport LibCore)
    endif()
endif()
