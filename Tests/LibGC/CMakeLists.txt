ladybird_test_suite(LibGC)

set(TEST_SOURCES
    TestBlockAllocator.cpp
    TestCompressedPointer.cpp
    TestExternalEntityTable.cpp
    TestGCContainers.cpp
    TestGCEphemeron.cpp
    TestGCFunction.cpp
    TestGCGenerations.cpp
    TestGCHeapGroup.cpp
    TestGCIdleCollection.cpp
    TestGCIncrementalSweep.cpp
    TestGCRustAPI.cpp
    TestGCThreads.cpp
    TestGCTimer.cpp
    TestGCTypeIsolation.cpp
    TestGCVisitor.cpp
    TestMember.cpp
    TestNanBoxedValue.cpp
    TestPrimitiveStorage.cpp
)

# The graph dump only lists the frames of the stack in a build with cpptrace, and it finds them by their frame
# pointers, which Windows does not keep. Its test runs WebAssembly code where the tests can, so it is an executable of
# its own, apart from the Rust library that TestLibGC links.
if (NOT WIN32 AND cpptrace_FOUND AND LADYBIRD_ENABLE_CPPTRACE)
    ladybird_test(TestGCGraphDump.cpp LibGC LIBS LibGC)
    if (TARGET wasm_callback_test)
        target_link_libraries(TestGCGraphDump PRIVATE wasm_callback_test)
        target_compile_definitions(TestGCGraphDump PRIVATE TEST_RUNS_WEBASSEMBLY=1)
    endif()
endif()

# Rust code that allocates from a heap, which only runs in a process that links LibGC as the C++ build does.
import_rust_crate(MANIFEST_PATH RustAPI/Cargo.toml CRATE_NAME libgc_api_test FEATURES allocator)

target_sources(TestLibGC PRIVATE ${TEST_SOURCES})
target_link_libraries(TestLibGC PRIVATE LibGC LibThreading libgc_api_test)

# The cage of a small address space, which a 39-bit one gets.
add_test(
    NAME TestLibGCSmallPrimitiveStorageCage
    COMMAND TestLibGC "cage_*"
    WORKING_DIRECTORY ${CMAKE_CURRENT_SOURCE_DIR}
)
set_tests_properties(TestLibGCSmallPrimitiveStorageCage PROPERTIES ENVIRONMENT "LIBGC_PRIMITIVE_STORAGE_CAGE_GIB=16")
ladybird_python_test(test-primitive-storage-small-cage.py ARGS $<TARGET_FILE:js>)

# Only Linux limits a process's address space with RLIMIT_AS, and a sanitizer's shadow memory needs more than the limit.
if (LINUX AND NOT ENABLE_ADDRESS_SANITIZER AND NOT ENABLE_MEMORY_SANITIZER AND NOT ENABLE_THREAD_SANITIZER)
    ladybird_python_test(test-primitive-storage-small-address-space.py ARGS $<TARGET_FILE:js>)
endif()
