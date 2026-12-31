ladybird_test_suite(LibCore)

set(TEST_SOURCES
    TestLibCoreAddressSpace.cpp
    TestLibCoreAnonymousBuffer.cpp
    TestLibCoreArgsParser.cpp
    TestLibCoreDeferredInvoke.cpp
    TestLibCoreDirectory.cpp
    TestLibCoreEventLoop.cpp
    TestLibCoreGeolocationAuthorization.cpp
    TestLibCoreHandle.cpp
    TestLibCoreImmutableBytes.cpp
    TestLibCoreMappedFile.cpp
    TestLibCoreMimeType.cpp
    TestLibCoreProcessHandles.cpp
    TestLibCorePromise.cpp
    TestLibCoreResource.cpp
    TestLibCoreStream.cpp
)

# FIXME: Change these tests to use a portable tempfile directory
if (LINUX)
    list(APPEND TEST_SOURCES TestLibCoreFileWatcher.cpp)
endif()

if (LINUX OR WIN32)
    list(APPEND TEST_SOURCES TestLibCoreProcessStatistics.cpp)
endif()

if (APPLE OR LINUX)
    list(APPEND TEST_SOURCES
        TestLibCoreFile.cpp
        TestLibCoreProcess.cpp
        TestLibCoreStandardPaths.cpp
    )
endif()

if (WIN32)
    list(APPEND TEST_SOURCES
        TestLibCoreCrashHandlerWindows.cpp
        TestLibCoreNotifierWindows.cpp
        TestLibCoreProcessWindows.cpp
        TestLibCoreStandardPathsWindows.cpp
    )

    # What the process tests spawn, to see from the other side what a spawn hands its child.
    add_executable(TestLibCoreProcessChild WindowsProcessChild.cpp)
    add_dependencies(TestLibCore TestLibCoreProcessChild)

    add_executable(TestLibCoreCrashHandlerChild WindowsCrashHandlerChild.cpp)
    target_link_libraries(TestLibCoreCrashHandlerChild PRIVATE AK LibCore)
    add_dependencies(TestLibCore TestLibCoreCrashHandlerChild)

    set(rust_crash_report_source "${LADYBIRD_SOURCE_DIR}/Tests/LibWebView/RustCrashReport.rs")
    foreach(panic_strategy abort unwind)
        set(crate_name "rust_crash_report_${panic_strategy}")
        set(rust_test_library "${CMAKE_CURRENT_BINARY_DIR}/${crate_name}.lib")
        add_custom_command(OUTPUT "${rust_test_library}"
            COMMAND ${CMAKE_COMMAND} -E env "CARGO_PKG_NAME=${crate_name}"
                ${RUST_RUSTC} --edition=2024 --crate-type=staticlib --crate-name=${crate_name}
                -Cpanic=${panic_strategy} -Cdebuginfo=1
                "${rust_crash_report_source}" -o "${rust_test_library}"
            DEPENDS "${rust_crash_report_source}" "${LADYBIRD_SOURCE_DIR}/Libraries/RustPanic.rs"
            VERBATIM)
        add_custom_target(TestLibCoreCrashHandlerRust_${panic_strategy} DEPENDS "${rust_test_library}")

        set(child TestLibCoreCrashHandlerChild_${panic_strategy})
        add_executable(${child} WindowsCrashHandlerChild.cpp)
        target_compile_definitions(${child} PRIVATE TEST_RUST_PANIC=1)
        target_link_libraries(${child} PRIVATE AK LibCore "${rust_test_library}" kernel32 ntdll Ws2_32 userenv)
        add_dependencies(${child} TestLibCoreCrashHandlerRust_${panic_strategy})
        add_dependencies(TestLibCore ${child})
    endforeach()
endif()

add_executable(TestLibCoreProcessHandlesChild ProcessHandlesChild.cpp)
target_link_libraries(TestLibCoreProcessHandlesChild PRIVATE AK LibCore LibMain)
ladybird_windows_bin(TestLibCoreProcessHandlesChild CONSOLE)
add_dependencies(TestLibCore TestLibCoreProcessHandlesChild)

target_sources(TestLibCore PRIVATE ${TEST_SOURCES})
target_link_libraries(TestLibCore PRIVATE LibThreading)

if (NOT WIN32)
    # These tests use the .txt files in the current directory.
    set_tests_properties(TestLibCore PROPERTIES WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}")
endif()
