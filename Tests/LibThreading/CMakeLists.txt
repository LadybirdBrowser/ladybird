ladybird_test_suite(LibThreading)

set(TEST_SOURCES
    TestThread.cpp
    TestThreadPool.cpp
)

target_sources(TestLibThreading PRIVATE ${TEST_SOURCES})
target_link_libraries(TestLibThreading PRIVATE LibThreading)
