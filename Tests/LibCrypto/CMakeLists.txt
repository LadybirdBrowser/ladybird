ladybird_test_suite(LibCrypto)

set(TEST_SOURCES
    TestHash.cpp
    TestHMAC.cpp
)

target_sources(TestLibCrypto PRIVATE ${TEST_SOURCES})
target_link_libraries(TestLibCrypto PRIVATE LibCrypto)
