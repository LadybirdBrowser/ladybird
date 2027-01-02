include(python_environment)

set(SOURCES
    Application.cpp
    CaptureFile.cpp
    Collection.cpp
    Debug.cpp
    Display.cpp
    Fixture.cpp
    Fuzzy.cpp
    TestRunCapture.cpp
    TestRunner.cpp
    TestWebView.cpp
    Variants.cpp
)

if (NOT WIN32)
    list(APPEND SOURCES StderrCapture.cpp)
endif()

add_library(test-web-runner OBJECT ${SOURCES})
target_compile_definitions(test-web-runner PRIVATE HAS_PDFJS=$<BOOL:${PDFJS_FOUND}>)
target_compile_definitions(test-web-runner PRIVATE LADYBIRD_PYTHON_EXECUTABLE="${LADYBIRD_TEST_PYTHON}")
target_link_libraries(test-web-runner PUBLIC AK LibCore LibDatabase LibDiff LibFileSystem LibGfx LibImageDecoders LibImageDecoderClient LibGamepad LibIPC LibJS LibMain LibRequests LibThreading LibURL LibWeb LibWebView)

if (APPLE)
    target_compile_definitions(test-web-runner PRIVATE LADYBIRD_BINARY_PATH="$<TARGET_FILE_DIR:ladybird>")
elseif (WIN32)
    target_link_libraries(test-web-runner PUBLIC LibDevTools)
endif()

add_executable(test-web test-web.cpp)
add_dependencies(test-web ladybird_build_resource_files ladybird_python_environment ${ladybird_helper_processes})
target_link_libraries(test-web PRIVATE test-web-runner)

if (WIN32)
    ladybird_windows_bin(test-web CONSOLE)
endif()

if (NOT BUILD_BROWSER_TESTS_ONLY)
    add_executable(test-page-snapshots PageSnapshotTest.cpp test-page-snapshots.cpp)
    target_link_libraries(test-page-snapshots PRIVATE test-web-runner)
    add_dependencies(test-page-snapshots ladybird_build_resource_files ladybird_python_environment ${ladybird_helper_processes})
    if (WIN32)
        ladybird_windows_bin(test-page-snapshots CONSOLE)
    endif()
endif()

if (BUILD_TESTING)
    ladybird_python_test(test-history-rate-limit-reset.py
        PYTHON_EXECUTABLE "${LADYBIRD_TEST_PYTHON}" ARGS $<TARGET_FILE:test-web>)
    ladybird_python_test(test-manual-rendering-reset.py
        PYTHON_EXECUTABLE "${LADYBIRD_TEST_PYTHON}" ARGS $<TARGET_FILE:test-web> TIMEOUT 240)
    ladybird_python_test(test-pointer-input-reset.py
        PYTHON_EXECUTABLE "${LADYBIRD_TEST_PYTHON}" ARGS $<TARGET_FILE:test-web> TIMEOUT 240)
    if (NOT WIN32)
        ladybird_python_test(test-long-log-message.py
            PYTHON_EXECUTABLE "${LADYBIRD_TEST_PYTHON}" ARGS $<TARGET_FILE:test-web>)
    endif()

    add_test(
        NAME LibWeb
        COMMAND $<TARGET_FILE:test-web> --per-test-timeout 120 -v -v
    )

    add_test(
        NAME LibWebExtensions
        COMMAND $<TARGET_FILE:test-web> --per-test-timeout 120
            --run-extension-tests -f "Text/input/WebExtensions/*"
            --results-dir test-dumps/extension-results
    )

    add_test(
        NAME LibWebPageSnapshots
        COMMAND $<TARGET_FILE:test-web> --per-test-timeout 120
            --run-page-snapshot-tests -f "Text/input/snapshot/*"
            --results-dir test-dumps/old-page-snapshot-results
    )

    if (NOT BUILD_BROWSER_TESTS_ONLY)
        add_test(
            NAME PageSnapshots
            COMMAND $<TARGET_FILE:test-page-snapshots> --per-test-timeout 120
                --results-dir test-dumps/page-snapshot-results
        )
        set_tests_properties(PageSnapshots PROPERTIES
            ENVIRONMENT LADYBIRD_SOURCE_DIR=${LADYBIRD_SOURCE_DIR}
            RUN_SERIAL TRUE)
        if (NOT WIN32)
            set_tests_properties(PageSnapshots PROPERTIES TIMEOUT_SIGNAL_NAME SIGTERM)
        endif()
    endif()

    add_test(
        NAME LibWebUIProcessSessionHistory
        COMMAND $<TARGET_FILE:test-web> --per-test-timeout 120
            --temporary-profile --run-ui-process-session-history-tests -f "Text/input/navigation/*"
            --results-dir test-dumps/ui-process-session-history-results
    )

    add_test(
        NAME LibWebSelectPickerReset
        COMMAND $<TARGET_FILE:test-web> -j1 --repeat 2 -f Text/input/Internals/select-picker-reset.html
            --results-dir test-dumps/select-picker-reset-results
    )

    set_tests_properties(LibWeb LibWebExtensions LibWebPageSnapshots LibWebUIProcessSessionHistory LibWebSelectPickerReset PROPERTIES
        ENVIRONMENT LADYBIRD_SOURCE_DIR=${LADYBIRD_SOURCE_DIR}
        RUN_SERIAL TRUE)
    # CTest refuses to run tests with a timeout signal on Windows.
    if (NOT WIN32)
        set_tests_properties(LibWeb LibWebExtensions LibWebPageSnapshots LibWebUIProcessSessionHistory PROPERTIES TIMEOUT_SIGNAL_NAME SIGTERM)
    endif()
endif()
