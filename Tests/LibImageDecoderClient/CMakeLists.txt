ladybird_test_suite(LibImageDecoderClient)

set(TEST_SOURCES
    TestImageDecoderClient.cpp
)

target_sources(TestLibImageDecoderClient PRIVATE ${TEST_SOURCES})
target_link_libraries(TestLibImageDecoderClient PRIVATE LibGfx LibImageDecoderClient LibIPC)
target_include_directories(TestLibImageDecoderClient PRIVATE "${LADYBIRD_SOURCE_DIR}/Services" "${CMAKE_BINARY_DIR}/Services")
