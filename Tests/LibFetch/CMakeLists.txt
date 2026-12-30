ladybird_test_suite(LibFetch)

set(TEST_SOURCES
    TestContentBlocker.cpp
    TestFetchBodyDeliveryGate.cpp
    TestFetchByteChannel.cpp
    TestFetchEngineMessages.cpp
    TestFetchEngineRecord.cpp
    TestFetchEventTypes.cpp
    TestFetchExecutor.cpp
    TestFetchRequest.cpp
    TestFetchWholeBodyRead.cpp
    TestGeneratedPages.cpp
)

target_sources(TestLibFetch PRIVATE ${TEST_SOURCES})
target_link_libraries(TestLibFetch PRIVATE LibFetch LibHTTP LibIPC LibRequests LibThreading LibURL LibWebCommon)
