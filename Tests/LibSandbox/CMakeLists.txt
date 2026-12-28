ladybird_test_suite(LibSandbox)
target_link_libraries(TestLibSandbox PRIVATE LibSandbox)

# Reads the policy of every helper, which each says in a header that its launcher reads too.
target_sources(TestLibSandbox PRIVATE TestHelperPolicies.cpp)
target_include_directories(TestLibSandbox PRIVATE ${LADYBIRD_SOURCE_DIR}/Services)

if (LINUX)
    # Applies the real sandbox of the image decoder, so it builds its sandbox source.
    target_sources(TestLibSandbox PRIVATE
        TestFileBroker.cpp
        TestImageDecoderSandbox.cpp
        TestLandlock.cpp
        TestSeccomp.cpp
        ${LADYBIRD_SOURCE_DIR}/Services/ImageDecoder/SandboxLinux.cpp
    )
endif()

if (APPLE)
    # Applies the real sandboxes of the helpers, so it builds their sandbox sources.
    target_sources(TestLibSandbox PRIVATE
        TestHelperSandboxes.cpp
        TestSeatbelt.cpp
        ${LADYBIRD_SOURCE_DIR}/Services/Compositor/SandboxMacOS.cpp
        ${LADYBIRD_SOURCE_DIR}/Services/RendererSandboxMacOS.cpp
    )
    target_link_libraries(TestLibSandbox PRIVATE LibWebView
        "-framework CoreFoundation" "-framework CoreServices" "-framework IOKit"
        "-framework IOSurface" "-framework Security" "-framework CoreGraphics"
    )

    ladybird_test(TestAudioServerSandbox.cpp LibSandbox LIBS LibSandbox "-framework AudioToolbox" "-framework CoreAudio")
    target_sources(TestAudioServerSandbox PRIVATE ${LADYBIRD_SOURCE_DIR}/Services/AudioServer/SandboxMacOS.cpp)
    target_include_directories(TestAudioServerSandbox PRIVATE ${LADYBIRD_SOURCE_DIR}/Services)
    set_tests_properties(TestAudioServerSandbox PROPERTIES SKIP_REGULAR_EXPRESSION "Skipping: this machine has no audio output")
endif()
