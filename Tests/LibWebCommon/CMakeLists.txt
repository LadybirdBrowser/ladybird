ladybird_test_suite(LibWebCommon)

set(TEST_SOURCES
    TestCSSPixels.cpp
    TestConsoleOutputBuffer.cpp
    TestDownloadFilename.cpp
    TestFetchEnumCodecs.cpp
    TestGamepadSharedState.cpp
    TestGamepadStateBuffer.cpp
    TestInsecureRequestsPolicy.cpp
    TestKeyEvent.cpp
    TestPermissionSnapshot.cpp
    TestPermissionsPolicy.cpp
    TestProhibitsMixedSecurityContexts.cpp
    TestRemoteViolationDirective.cpp
    TestServiceWorkerTypes.cpp
    TestSiteCompatibility.cpp
    TestStorageEndpoint.cpp
    TestStorageKey.cpp
    TestStrings.cpp
    TestWebDriverInputResponse.cpp
)

target_sources(TestLibWebCommon PRIVATE ${TEST_SOURCES})
target_link_libraries(TestLibWebCommon PRIVATE LibHTTP LibIPC LibThreading LibURL LibWebCommon)
