ladybird_python_test(test-private-window-options.py ARGS $<TARGET_FILE:ladybird>)

if (BUILD_TESTING AND NOT WIN32)
    if (APPLE OR LINUX)
        ladybird_python_test(test-devtools-catch-up-layout.py ARGS $<TARGET_FILE:ladybird>)
        ladybird_python_test(test-devtools-client-follows-the-tab.py ARGS $<TARGET_FILE:ladybird>)
        ladybird_python_test(test-devtools-network-events.py ARGS $<TARGET_FILE:ladybird>)
        ladybird_python_test(test-iframe-console.py ARGS $<TARGET_FILE:ladybird>)
        ladybird_python_test(test-console-previews.py ARGS $<TARGET_FILE:ladybird>)
        ladybird_python_test(test-console-output-escapes-control-characters.py ARGS $<TARGET_FILE:ladybird>)
        ladybird_python_test(test-terminal-control-characters.py ARGS $<TARGET_FILE:ladybird>)
        ladybird_python_test(test-headless-page-info.py ARGS $<TARGET_FILE:ladybird> TIMEOUT 180)
        ladybird_python_test(test-hub-launcher-exit.py ARGS $<TARGET_FILE:Hub>)
        ladybird_python_test(test-message-port-collection.py ARGS $<TARGET_FILE:WebDriver>)
        ladybird_python_test(test-shared-stylesheet-memory.py ARGS $<TARGET_FILE:WebDriver> TIMEOUT 180)
        ladybird_python_test(test-stderr-gone.py ARGS $<TARGET_FILE:ladybird>)
        ladybird_python_test(test-terminal-status-line.py ARGS $<TARGET_FILE:ladybird>)
        ladybird_python_test(test-user-agent-preset-reaches-child-frames.py ARGS $<TARGET_FILE:ladybird>)
        ladybird_python_test(test-webdriver-browser-crash-recovery.py ARGS $<TARGET_FILE:WebDriver>)
        ladybird_python_test(test-webdriver-canvas-before-compositor.py ARGS $<TARGET_FILE:WebDriver>)
        ladybird_python_test(test-webdriver-compositor-dies-as-a-process-connects.py ARGS $<TARGET_FILE:WebDriver>)
        ladybird_python_test(test-webdriver-compositor-reconnect.py ARGS $<TARGET_FILE:WebDriver>)
        ladybird_python_test(test-webdriver-tabs-with-stopped-compositor.py ARGS $<TARGET_FILE:WebDriver> TIMEOUT 180)
        ladybird_python_test(test-webdriver-crash-report.py ARGS $<TARGET_FILE:WebDriver>)
        ladybird_python_test(test-webdriver-worker-terminated-while-starting.py ARGS $<TARGET_FILE:WebDriver>)
        ladybird_python_test(test-window-size-reaches-every-page.py ARGS $<TARGET_FILE:ladybird>)
        ladybird_python_test(test-worker-error-console.py ARGS $<TARGET_FILE:ladybird>)

        foreach(helper IN ITEMS Compositor:ladybird-gpu ImageDecoder:ladybird-image RequestServer:ladybird-net)
            string(REPLACE ":" ";" helper "${helper}")
            list(GET helper 0 test_name)
            list(GET helper 1 process_name)
            ladybird_python_test(test-webdriver-crash-report.py
                NAME Test${test_name}CrashReport
                ARGS $<TARGET_FILE:WebDriver> --process ${process_name}
            )
        endforeach()
    endif()

    # The browser's UI runs on Qt's offscreen platform here, with no display. The macOS UI takes every window for an
    # AppKit view, which only the Cocoa platform makes.
    if (LINUX)
        ladybird_python_test(test-webdriver-bookmarks-page.py ARGS $<TARGET_FILE:WebDriver>)
        ladybird_python_test(test-webdriver-discarded-tab.py ARGS $<TARGET_FILE:WebDriver>)
        ladybird_python_test(test-webdriver-graphical-picture-in-picture.py ARGS $<TARGET_FILE:WebDriver>)
        ladybird_python_test(test-webdriver-graphical-pointer-actions.py ARGS $<TARGET_FILE:WebDriver>)
    endif()

    ladybird_python_test(test-webdriver-back-press-across-a-crash.py ARGS $<TARGET_FILE:WebDriver>)
    ladybird_python_test(test-webdriver-bidi.py ARGS $<TARGET_FILE:WebDriver>)
    ladybird_python_test(test-webdriver-click-count-across-commands.py ARGS $<TARGET_FILE:WebDriver>)
    ladybird_python_test(test-webdriver-command-privileges.py ARGS $<TARGET_FILE:WebDriver>)
    ladybird_python_test(test-webdriver-content-blocker-list-hsts.py ARGS $<TARGET_FILE:WebDriver>)
    ladybird_python_test(test-webdriver-content-blockers.py ARGS $<TARGET_FILE:WebDriver> TIMEOUT 180)
    ladybird_python_test(test-webdriver-crash-between-documents.py ARGS $<TARGET_FILE:WebDriver>)
    ladybird_python_test(test-webdriver-default-browser.py ARGS $<TARGET_FILE:WebDriver>)
    ladybird_python_test(test-webdriver-delete-session.py ARGS $<TARGET_FILE:WebDriver>)
    ladybird_python_test(test-webdriver-detached-shadow-root.py ARGS $<TARGET_FILE:WebDriver>)
    ladybird_python_test(test-webdriver-element-attribute.py ARGS $<TARGET_FILE:WebDriver>)
    ladybird_python_test(test-webdriver-element-commands.py ARGS $<TARGET_FILE:WebDriver>)
    ladybird_python_test(test-webdriver-element-from-removed-frame.py ARGS $<TARGET_FILE:WebDriver>)
    ladybird_python_test(test-webdriver-element-screenshot.py ARGS $<TARGET_FILE:WebDriver>)
    ladybird_python_test(test-webdriver-element-send-keys-files.py ARGS $<TARGET_FILE:WebDriver>)
    ladybird_python_test(test-webdriver-error-keep-alive.py ARGS $<TARGET_FILE:WebDriver>)
    ladybird_python_test(test-webdriver-extension-new-tab-page.py ARGS $<TARGET_FILE:WebDriver> $<TARGET_FILE:ladybird>)
    ladybird_python_test(test-webdriver-extension-shortcuts.py ARGS $<TARGET_FILE:WebDriver>)
    ladybird_python_test(test-webdriver-force-dark.py ARGS $<TARGET_FILE:WebDriver>)
    ladybird_python_test(test-webdriver-network-error-pages.py ARGS $<TARGET_FILE:WebDriver>)
    ladybird_python_test(test-webdriver-new-window-from-sandboxed-page.py ARGS $<TARGET_FILE:WebDriver>)
    ladybird_python_test(test-webdriver-permissions-settings.py ARGS $<TARGET_FILE:WebDriver>)
    if (PDFJS_FOUND)
        ladybird_python_test(test-webdriver-pdf-viewer-ignores-the-csp-of-its-pdf.py ARGS $<TARGET_FILE:WebDriver>)
        ladybird_python_test(test-webdriver-pdf-viewer-has-no-storage.py ARGS $<TARGET_FILE:WebDriver>)
    endif()
    ladybird_python_test(test-webdriver-rejects-web-page-requests.py ARGS $<TARGET_FILE:WebDriver>)
    ladybird_python_test(test-webdriver-screenshot-with-cross-site-iframe.py ARGS $<TARGET_FILE:WebDriver>)
    ladybird_python_test(test-webdriver-search-engine-settings.py ARGS $<TARGET_FILE:WebDriver>)
    ladybird_python_test(test-webdriver-set-permission.py ARGS $<TARGET_FILE:WebDriver>)
    ladybird_python_test(test-webdriver-settings-changes.py ARGS $<TARGET_FILE:WebDriver>)
    ladybird_python_test(test-webdriver-settings-save-failure.py ARGS $<TARGET_FILE:WebDriver>)
    ladybird_python_test(test-webdriver-site-zoom.py ARGS $<TARGET_FILE:WebDriver>)
    ladybird_python_test(test-webdriver-user-scripts.py ARGS $<TARGET_FILE:WebDriver> TIMEOUT 180)
    ladybird_python_test(test-webdriver-web-ui-pages-share-a-process.py ARGS $<TARGET_FILE:WebDriver>)

    ladybird_python_test(test-webdriver-session-history.py
        ARGS $<TARGET_FILE:WebDriver>
        ENVIRONMENT "XDG_DATA_HOME=${CMAKE_CURRENT_BINARY_DIR}/session-history-data"
    )
endif()

if (BUILD_TESTING AND WIN32)
    ladybird_python_test(test-webdriver-crash-report.py ARGS $<TARGET_FILE:WebDriver>)
endif()

if (BUILD_BROWSER_TESTS_ONLY)
    return()
endif()

ladybird_test_suite(LibWebView)
# TestHelperProcessPaths looks for these where the browser would.
add_dependencies(TestLibWebView Compositor ImageDecoder RequestServer SystemProbe WebContent)

set(TEST_SOURCES
    TestAccessibilityTreeManager.cpp
    TestAudioServerActivity.cpp
    TestAutocompleteMuxer.cpp
    TestAutocompleteRanker.cpp
    TestBlobURLStore.cpp
    TestCanonicalBrowsingContextGroup.cpp
    TestCookieJar.cpp
    TestDownloadStore.cpp
    TestExtension.cpp
    TestExtensionNewTab.cpp
    TestExternalURLHandler.cpp
    TestFaviconStore.cpp
    TestHelperProcessEnvironment.cpp
    TestHelperProcessPaths.cpp
    TestHistoryStore.cpp
    TestHSTSStore.cpp
    TestIndexedDBStore.cpp
    TestInternalPageInfo.cpp
    TestLingeringIndicator.cpp
    TestMediaSessionCoordinator.cpp
    TestNavigationLoader.cpp
    TestNotificationAttribution.cpp
    TestNotificationFreedesktopArguments.cpp
    TestNowPlayingInfo.cpp
    TestOmnibox.cpp
    TestPictureInPictureWindow.cpp
    TestPlatformFeatures.cpp
    TestProfile.cpp
    TestRecentLossCounter.cpp
    TestServiceWorkerCacheStorage.cpp
    TestServiceWorkerStore.cpp
    TestSessionHistory.cpp
    TestSessionHistoryTraversalQueue.cpp
    TestSettings.cpp
    TestSiteCompatibilityDataLoading.cpp
    TestSleepInhibitionReason.cpp
    TestStorageAreaRegistry.cpp
    TestStorageJar.cpp
    TestSystemCertificates.cpp
    TestSystemDescription.cpp
    TestTabIndicators.cpp
    TestTabPerformanceStats.cpp
    TestWebDriverBiDiNetwork.cpp
    TestWebViewURL.cpp
)

if (LADYBIRD_ENABLE_UPDATE_CHECK)
    list(APPEND TEST_SOURCES TestUpdateCheck.cpp)
endif()

if (APPLE OR LINUX)
    list(APPEND TEST_SOURCES
        TestCrashReport.cpp
        TestCrashReportReview.cpp
        TestCrashReportStore.cpp
        TestOpenLocalFileForRenderer.cpp
    )
endif()

if (APPLE)
    list(APPEND TEST_SOURCES TestPageBackingStores.cpp TestProcessReaper.cpp)
endif()

if (LINUX)
    list(APPEND TEST_SOURCES TestAudioDaemonSocket.cpp TestCameraDaemonSocket.cpp TestDesktopPortals.cpp)
endif()

if (WIN32)
    list(APPEND TEST_SOURCES TestCrashReportStore.cpp TestCrashReportWindows.cpp)

    add_dependencies(TestLibWebView TestLibCoreCrashHandlerChild)
endif()

if ((APPLE AND NOT IOS) OR LINUX)
    target_link_libraries(TestLibWebView PRIVATE LibWebSocket OpenSSL::Crypto OpenSSL::SSL)
    target_sources(TestLibWebView PRIVATE
        TestWebDriverSession.cpp
        "${LADYBIRD_SOURCE_DIR}/Services/WebDriver/BiDiSession.cpp"
        "${LADYBIRD_SOURCE_DIR}/Services/WebDriver/BrowserConnection.cpp"
        "${LADYBIRD_SOURCE_DIR}/Services/WebDriver/Client.cpp"
        "${LADYBIRD_SOURCE_DIR}/Services/WebDriver/Session.cpp"
        "${LADYBIRD_SOURCE_DIR}/Services/WebDriver/WebSocket.cpp"
    )
    target_include_directories(TestLibWebView PRIVATE "${LADYBIRD_SOURCE_DIR}/Services" "${CMAKE_BINARY_DIR}/Services")
    set_tests_properties(TestLibWebView PROPERTIES TIMEOUT 120)
endif()

if (APPLE AND NOT IOS)
    target_sources(TestLibWebView PRIVATE TestWebDriverMachBootstrap.cpp)
endif()

if (NOT WIN32)
    set(HEADLESS_TEST_SOURCES
        TestApplicationDestruction.cpp
        TestAutocomplete.cpp
        TestBeforeUnload.cpp
        TestBlockedResources.cpp
        TestBrowserHistoryTraversal.cpp
        TestBrowserPageNavigation.cpp
        TestChildFrameReports.cpp
        TestColorPicker.cpp
        TestCompositorRelaunchFailure.cpp
        TestCompositorStartup.cpp
        TestCrashOverlay.cpp
        TestCrashReportSubmission.cpp
        TestExtensionCommands.cpp
        TestExtensionDiscard.cpp
        TestExtensionIdentity.cpp
        TestExtensionMessagesAtStart.cpp
        TestExtensionToolbarIcons.cpp
        TestExtensionWebRequests.cpp
        TestExternalURLNavigation.cpp
        TestFavicon.cpp
        TestFileDownloader.cpp
        TestFindInPageResults.cpp
        TestFocusWithoutSystemFocus.cpp
        TestFormValidationMessage.cpp
        TestFreshTabNavigatesRemoteFrame.cpp
        TestFullPageScreenshot.cpp
        TestGCGraphDump.cpp
        TestGamepadExposure.cpp
        TestHTTPAuthentication.cpp
        TestHeadlessTestEnvironment.cpp
        TestHistoryResourceAccess.cpp
        TestHistoryTraversalPolicies.cpp
        TestImageDecoderIsolation.cpp
        TestInputMethodState.cpp
        TestInspectDOMTree.cpp
        TestKeyEventDocuments.cpp
        TestLinkHoverStatus.cpp
        TestLocalFileNavigation.cpp
        TestMessagesToUnloadedPage.cpp
        TestNavigationDownloads.cpp
        TestNavigationFetch.cpp
        TestNavigationRequestServerClients.cpp
        TestNavigationStop.cpp
        TestPasteShortcuts.cpp
        TestPermissionPromptCancellation.cpp
        TestPictureInPictureUserActivation.cpp
        TestPictureInPictureWindowControls.cpp
        TestPictureInPictureWindowLifetime.cpp
        TestPlacementPolicy.cpp
        TestProcessPlacement.cpp
        TestRendererAllocatedIds.cpp
        TestRendererAttentionClaims.cpp
        TestRendererClipboardFormats.cpp
        TestRendererCookieAccess.cpp
        TestRendererExtensionTeardown.cpp
        TestRendererOriginClaims.cpp
        TestRendererPermissionSnapshots.cpp
        TestRendererPostedMessages.cpp
        TestRendererResponseBodyClaims.cpp
        TestRendererTraversals.cpp
        TestRendererViolationReports.cpp
        TestRendererWebDriverContext.cpp
        TestRequestServerClientSessions.cpp
        TestRequestServerDiskCaches.cpp
        TestRequestServerRelaunchFailure.cpp
        TestServiceWorkerRegistry.cpp
        TestShadowTreeTooltipsAndLinks.cpp
        TestSharedWorkerHost.cpp
        TestSpareWebContentProcess.cpp
        TestSystemTimeZone.cpp
        TestTabOpenFailure.cpp
        TestTitleElementChanges.cpp
        TestUserActivation.cpp
        TestViewSource.cpp
        TestWebCompatReport.cpp
        TestWebContentRelaunchFailure.cpp
        TestWorkerSettings.cpp
    )
    list(APPEND TEST_SOURCES ${HEADLESS_TEST_SOURCES})
endif()

target_sources(TestLibWebView PRIVATE ${TEST_SOURCES})
target_link_libraries(TestLibWebView PRIVATE LibAudio LibCompositing LibDatabase LibGamepad LibGC LibGfx LibHTTP LibIPC LibRequests LibThreading LibURL LibWeb LibWebCommon LibWebView)

if (APPLE)
    add_dependencies(TestLibWebView ProcessReaper)
endif()

if (LINUX)
    pkg_check_modules(DBUS REQUIRED IMPORTED_TARGET dbus-1)
    target_link_libraries(TestLibWebView PRIVATE PkgConfig::DBUS)

    include(audio)
    if (LADYBIRD_AUDIO_BACKEND STREQUAL "PULSE")
        set_property(SOURCE TestAudioDaemonSocket.cpp APPEND PROPERTY COMPILE_DEFINITIONS HAVE_PULSEAUDIO=1)
    endif()
endif()

if ((APPLE OR LINUX) AND cpptrace_FOUND AND LADYBIRD_ENABLE_CPPTRACE)
    set_property(SOURCE TestCrashReport.cpp APPEND PROPERTY COMPILE_DEFINITIONS TEST_HAS_CPPTRACE=1)
    if (CMAKE_BUILD_TYPE STREQUAL "Release" AND NOT LADYBIRD_GENERATE_SYMBOL_FILES)
        set_property(SOURCE TestCrashReport.cpp APPEND PROPERTY COMPILE_OPTIONS -g1)
    endif()
endif()

if (LINUX AND CMAKE_SYSTEM_PROCESSOR STREQUAL "x86_64")
    add_library(CrashReportLateLibrary SHARED CrashReportLateLibrary.cpp)
    add_dependencies(TestLibWebView CrashReportLateLibrary)
    set_property(SOURCE TestCrashReport.cpp APPEND PROPERTY COMPILE_DEFINITIONS TEST_CRASH_REPORT_LATE_LIBRARY="$<TARGET_FILE:CrashReportLateLibrary>")
    target_link_libraries(TestLibWebView PRIVATE ${CMAKE_DL_LIBS})
endif()

if (TARGET wasm_callback_test)
    ladybird_test(TestCrashReportGeneratedCode.cpp LibWebView LIBS LibGC LibJS LibWebView wasm_callback_test)
    # The reports name this executable's frames from its dynamic symbol table.
    set_target_properties(TestCrashReportGeneratedCode PROPERTIES ENABLE_EXPORTS ON)
    set_tests_properties(TestCrashReportGeneratedCode PROPERTIES TIMEOUT 120)
    if (cpptrace_FOUND AND LADYBIRD_ENABLE_CPPTRACE)
        target_compile_definitions(TestCrashReportGeneratedCode PRIVATE TEST_HAS_CPPTRACE=1)
    endif()
endif()

if (APPLE OR LINUX)
    foreach(panic_strategy abort unwind)
        set(rust_test_library "${CMAKE_CURRENT_BINARY_DIR}/librust_crash_report_${panic_strategy}.a")
        set(ARG_CRATE_NAME "rust_crash_report_${panic_strategy}")
        add_custom_command(OUTPUT "${rust_test_library}"
            COMMAND ${CMAKE_COMMAND} -E env "CARGO_PKG_NAME=${ARG_CRATE_NAME}"
                ${RUST_RUSTC} --edition=2024 --crate-type=staticlib --crate-name=${ARG_CRATE_NAME}
                -Cpanic=${panic_strategy} -Cdebuginfo=1
                "${CMAKE_CURRENT_SOURCE_DIR}/RustCrashReport.rs" -o "${rust_test_library}"
            DEPENDS RustCrashReport.rs "${LADYBIRD_SOURCE_DIR}/Libraries/RustPanic.rs"
            VERBATIM)
        add_custom_target(${ARG_CRATE_NAME}_build DEPENDS "${rust_test_library}")
        ladybird_test(TestRustCrashReport.cpp LibWebView NAME TestRustCrashReport_${panic_strategy}
            LIBS LibWebView "${rust_test_library}")
        if (LINUX AND panic_strategy STREQUAL "unwind")
            # Keep the fixture's Rust standard library private to the test executable. Exported, it would take the
            # place of the copies in Ladybird's shared libraries, which then install their panic hooks into it.
            get_filename_component(rust_test_library_name "${rust_test_library}" NAME)
            target_link_options(TestRustCrashReport_${panic_strategy} PRIVATE "LINKER:--exclude-libs,${rust_test_library_name}")
        endif()
        set_tests_properties(TestRustCrashReport_${panic_strategy} PROPERTIES TIMEOUT 60)
        add_dependencies(TestRustCrashReport_${panic_strategy} ${ARG_CRATE_NAME}_build)
        if (panic_strategy STREQUAL "unwind")
            target_compile_definitions(TestRustCrashReport_${panic_strategy} PRIVATE TEST_RUST_UNWIND=1)
        endif()
        if (cpptrace_FOUND AND LADYBIRD_ENABLE_CPPTRACE)
            target_compile_definitions(TestRustCrashReport_${panic_strategy} PRIVATE TEST_HAS_CPPTRACE=1)
        endif()
    endforeach()
endif()


if (NOT WIN32)
    target_sources(TestLibWebView PRIVATE HeadlessTest.cpp)
    target_link_libraries(TestLibWebView PRIVATE LibCrypto LibDiff LibImageDecoders LibImageDecoderClient LibJS ZLIB::ZLIB)
    add_dependencies(TestLibWebView ladybird_build_resource_files ${ladybird_helper_processes})
    set_tests_properties(TestLibWebView PROPERTIES TIMEOUT 1800 ENVIRONMENT LADYBIRD_SOURCE_DIR=${LADYBIRD_SOURCE_DIR})
    if (APPLE)
        target_compile_definitions(TestLibWebView PRIVATE LADYBIRD_BINARY_PATH="$<TARGET_FILE_DIR:ladybird>")
    endif()
endif()

if (BUILD_TESTING AND NOT WIN32)
    ladybird_python_test(test-build-information.py)
    ladybird_python_test(test-webdriver-bidi-cleanup.py TIMEOUT 30)
endif()
