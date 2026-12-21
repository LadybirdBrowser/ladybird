add_subdirectory("test-web")

if (BUILD_TESTING AND NOT WIN32)
    ladybird_python_test(test-webdriver-http-error-responses.py ARGS $<TARGET_FILE:WebDriver>)
    ladybird_python_test(test-devtools-extensions.py ARGS $<TARGET_FILE:test-web>)
    ladybird_python_test(test-devtools-module-environment.py ARGS $<TARGET_FILE:ladybird>)
    ladybird_python_test(test-devtools-port.py ARGS $<TARGET_FILE:ladybird>)
    ladybird_python_test(test-devtools-indexed-db-records.py ARGS $<TARGET_FILE:ladybird>)
endif()

if (BUILD_BROWSER_TESTS_ONLY)
    return()
endif()

ladybird_test_suite(LibWeb)

set(TEST_SOURCES
    TestBlobBytes.cpp
    TestCSSDecodeBytes.cpp
    TestCSSIDSpeed.cpp
    TestCSSPropertyList.cpp
    TestEventLoop.cpp
    TestFaviconDecoding.cpp
    TestFetchAlgorithms.cpp
    TestFetchBodyStream.cpp
    TestFetchController.cpp
    TestFetchControllerRegistry.cpp
    TestFetchResponse.cpp
    TestFetchTaskDestination.cpp
    TestFetchURL.cpp
    TestHighResolutionTime.cpp
    TestImageData.cpp
    TestInlineStyle.cpp
    TestLoaderConfig.cpp
    TestLocalTraversableNavigable.cpp
    TestMimeSniff.cpp
    TestNumbers.cpp
    TestPageHoverLink.cpp
    TestSecureContexts.cpp
    TestSessionHistoryEntry.cpp
    TestSharedCompiledStyleSheet.cpp
    TestSimpleRealm.cpp
    TestSourceHighlighter.cpp
    TestStyleEngineBridge.cpp
    TestWindowProxyWorld.cpp
    TestWrapperWorld.cpp
)

if (NOT WIN32)
    list(APPEND TEST_SOURCES
        # These call Rust FFI symbols directly, which the lagom-web DLL does not export.
        TestCSSSyntaxParser.cpp
        TestLengthAbsolutizeParity.cpp
        TestStylePropertyMetadataParity.cpp
        TestStructuredSerializeCorpus.cpp
        TestStructuredSerializeDurability.cpp
        TestStructuredSerializeFormat.cpp
        TestStructuredSerializeHardening.cpp
        TestStructuredSerializeSharedArrayBuffer.cpp
    )
endif()

target_sources(TestLibWeb PRIVATE ${TEST_SOURCES})
target_link_libraries(TestLibWeb PRIVATE LibCompositing LibCrypto LibFileSystem LibGC LibGfx LibHTTP LibIPC LibJS LibRequests LibThreading LibURL LibWeb LibWebCommon LibWebView)

# NB: This one needs a process of its own: its agents must not share one with the persistent main-thread VM of the suite.
ladybird_test(TestAgentThreads.cpp LibWeb LIBS LibCore LibGC LibGfx LibIPC LibJS LibThreading LibURL LibWeb LibWebCommon)

# NB: This one installs a font provider with no installed fonts, which the font database of the suite can't swap for.
ladybird_test(TestFontPluginWithoutInstalledFonts.cpp LibWeb LIBS LibCore LibGfx LibWeb)
set_property(SOURCE TestFontPluginWithoutInstalledFonts.cpp APPEND PROPERTY COMPILE_DEFINITIONS LADYBIRD_SOURCE_DIR="${LADYBIRD_SOURCE_DIR}")

# The check reads the symbols of the build's objects with nm, which can't see into an LTO build's bitcode objects and
# isn't the toolchain's symbol reader on Windows.
if (BUILD_TESTING AND NOT WIN32 AND NOT CMAKE_INTERPROCEDURAL_OPTIMIZATION)
    ladybird_python_test("${LADYBIRD_SOURCE_DIR}/Meta/check-dead-rust-exports.py"
        NAME TestDeadRustExports
        ARGS
            --nm ${CMAKE_NM}
            --compile-commands ${CMAKE_BINARY_DIR}/compile_commands.json
            --source-root ${LADYBIRD_SOURCE_DIR}
            $<TARGET_FILE:libweb_bindings_rust>
            $<TARGET_FILE:libfetch_rust>)
endif()


add_subdirectory("AccessibilityBridge")
add_subdirectory("AccessibilityBridgeMac")
