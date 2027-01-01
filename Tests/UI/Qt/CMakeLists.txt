if (NOT Qt6_FOUND)
    return()
endif()

add_library(QtTestMain OBJECT
    QtTestMain.cpp
    "${LADYBIRD_SOURCE_DIR}/Libraries/LibTest/AssertionHandler.cpp"
)
target_link_libraries(QtTestMain PRIVATE AK LibCore LibTest Qt::Core Qt::Gui Qt::Widgets)
ladybird_test_suite(UI/Qt NO_TEST CUSTOM_MAIN "$<TARGET_OBJECTS:QtTestMain>")
target_link_libraries(TestUIQt PRIVATE LibCore LibDatabase LibFileSystem LibGfx LibIPC LibURL LibWeb LibWebCommon LibWebView ladybird_impl)

add_library(QtEventLoopTestMain OBJECT
    QtEventLoopTestMain.cpp
    "${LADYBIRD_SOURCE_DIR}/Libraries/LibTest/AssertionHandler.cpp"
)
target_link_libraries(QtEventLoopTestMain PRIVATE AK LibCore LibTest Qt::Core)

ladybird_test("TestEventLoopImplementation.cpp" UI/Qt
    CUSTOM_MAIN "$<TARGET_OBJECTS:QtEventLoopTestMain>"
    LIBS LibThreading ladybird_impl
)

ladybird_test("TestFullscreenDebounce.cpp" UI/Qt
    CUSTOM_MAIN "$<TARGET_OBJECTS:QtEventLoopTestMain>"
    LIBS LibThreading ladybird_impl
)

if (WIN32)
    add_executable(ExternalURLHandlerHelper ExternalURLHandlerHelper.cpp)
    target_link_libraries(ExternalURLHandlerHelper PRIVATE Qt::Core)
    ladybird_windows_bin(ExternalURLHandlerHelper CONSOLE)

    ladybird_test("TestExternalURLHandlerWindows.cpp" UI/Qt
        CUSTOM_MAIN "$<TARGET_OBJECTS:QtEventLoopTestMain>"
        LIBS LibURL LibWebView ladybird_impl advapi32 ole32 shell32 shlwapi
    )
    target_compile_definitions(TestExternalURLHandlerWindows PRIVATE URL_HANDLER_HELPER="$<TARGET_FILE:ExternalURLHandlerHelper>")
    add_dependencies(TestExternalURLHandlerWindows ExternalURLHandlerHelper)

    foreach(variant IN ITEMS Counting Waiting)
        set(helper ExternalURLHandlerHelper${variant})
        set(test TestExternalURLHandlerWindows${variant})
        add_executable(${helper} ExternalURLHandlerHelperCounting.cpp)
        target_link_libraries(${helper} PRIVATE Qt::Core)
        ladybird_windows_bin(${helper} CONSOLE)
        ladybird_test("TestExternalURLHandlerWindowsCounting.cpp" UI/Qt
            NAME ${test}
            CUSTOM_MAIN "$<TARGET_OBJECTS:QtEventLoopTestMain>"
            LIBS LibURL LibWebView ladybird_impl advapi32 ole32 shell32 shlwapi
        )
        target_compile_definitions(${test} PRIVATE URL_HANDLER_HELPER="$<TARGET_FILE:${helper}>")
        add_dependencies(${test} ${helper})
    endforeach()
    target_compile_definitions(TestExternalURLHandlerWindowsWaiting PRIVATE WAIT_FOR_HELPER_EXIT)

    add_executable(URLHandlerTrial URLHandlerTrial.cpp)
    target_link_libraries(URLHandlerTrial PRIVATE AK LibCore LibURL LibWebView ladybird_impl advapi32 ole32 shell32 shlwapi user32)
    target_compile_definitions(URLHandlerTrial PRIVATE URL_HANDLER_HELPER="$<TARGET_FILE:ExternalURLHandlerHelperCounting>")
    add_dependencies(URLHandlerTrial ExternalURLHandlerHelperCounting)
    ladybird_windows_bin(URLHandlerTrial CONSOLE)
endif()

set(TEST_SOURCES
    TestBackingStoreRelease.cpp
    TestBookmarkStore.cpp
    TestChromeIcons.cpp
    TestClipboardItem.cpp
    TestDisplaySourcePicker.cpp
    TestDownloadPresentation.cpp
    TestHiddenPageSizing.cpp
    TestInputMethodModules.cpp
    TestJavaScriptDialog.cpp
    TestKeyEventModifiers.cpp
    TestLadybirdMenu.cpp
    TestLocationEdit.cpp
    TestNativeTextEditingLineEdit.cpp
    TestNativeWindowContainerFocus.cpp
    TestPageCover.cpp
    TestPasskeyPopover.cpp
    TestPermissionPromptPopover.cpp
    TestPopoverControls.cpp
    TestPopoverFading.cpp
    TestPopoverScrolling.cpp
    TestProcessManagerWindow.cpp
    TestScreenshotSelectionOverlay.cpp
    TestScreenshotViewer.cpp
    TestSelectDropdown.cpp
    TestSessionHistorySnapshotStorage.cpp
    TestSessionStore.cpp
    TestSiteSettingsPopover.cpp
    TestStringUtils.cpp
    TestTabBar.cpp
    TestVulkanWindowGeometry.cpp
    TestWaylandSurfaceGeometry.cpp
    TestWebCompatReportReview.cpp
    TestWebContentViewInputMethod.cpp
    TestWheelInput.cpp
    TestWindowCloseCoordinator.cpp
    TestWindowControlButton.cpp
)

# AppKit tracks swipes itself.
if (NOT APPLE)
    list(APPEND TEST_SOURCES
        TestSwipeNavigation.cpp
    )
endif()

# Crash reports are only saved on macOS and Linux.
if (APPLE OR LINUX)
    list(APPEND TEST_SOURCES
        TestCrashReportReviewWidget.cpp
    )
endif()

# Only Linux reads the system's settings from the desktop's settings portal.
if (LINUX AND NOT ANDROID)
    list(APPEND TEST_SOURCES
        TestSystemAppearance.cpp
    )
    find_package(PkgConfig REQUIRED)
    pkg_check_modules(WAYLAND_TEST IMPORTED_TARGET wayland-client wayland-scanner wayland-server)
    if (WAYLAND_TEST_FOUND)
        list(APPEND TEST_SOURCES
            TestWaylandOutputScale.cpp
        )
        target_link_libraries(TestUIQt PRIVATE LibThreading PkgConfig::WAYLAND_TEST)
    endif()
endif()

target_sources(TestUIQt PRIVATE ${TEST_SOURCES})
set_property(SOURCE TestChromeIcons.cpp TestProcessManagerWindow.cpp APPEND PROPERTY COMPILE_DEFINITIONS TEST_RESOURCE_ROOT="${LADYBIRD_SOURCE_DIR}/Base/res")

# QtTestMain runs on the offscreen platform plugin. Static Qt needs it imported explicitly, and Windows needs it
# copied alongside the default platform plugin deployed by the ladybird target.
ladybird_import_qt_plugin(TestUIQt QOffscreenIntegrationPlugin)
if (TARGET Qt6::QOffscreenIntegrationPlugin)
    add_test(NAME TestUIQt COMMAND TestUIQt WORKING_DIRECTORY ${CMAKE_CURRENT_SOURCE_DIR})

    if (LINUX AND NOT ANDROID)
        ladybird_find_program(DBUS_DAEMON dbus-daemon)
        if (DBUS_DAEMON)
            ladybird_test("TestSettingsPortal.cpp" UI/Qt LIBS ladybird_impl Qt::DBus)
            ladybird_import_qt_plugin(TestSettingsPortal QOffscreenIntegrationPlugin)
            ladybird_test("TestExternalURLHandler.cpp" UI/Qt
                CUSTOM_MAIN "$<TARGET_OBJECTS:QtEventLoopTestMain>"
                LIBS LibThreading LibURL LibWebView ladybird_impl Qt::DBus
            )
        endif()
    endif()

    if (WIN32)
        add_custom_command(TARGET TestUIQt POST_BUILD
            COMMAND ${CMAKE_COMMAND} -E make_directory "$<TARGET_FILE_DIR:TestUIQt>/platforms"
            COMMAND ${CMAKE_COMMAND} -E copy_if_different
                "$<TARGET_FILE:Qt6::QOffscreenIntegrationPlugin>"
                "$<TARGET_FILE_DIR:TestUIQt>/platforms/"
            VERBATIM
        )
    endif()

    # FIXME: On Windows, UBSan stops browser startup when Qt stores a captureless action callback.
    if (APPLE OR LINUX)
        foreach(target IN ITEMS TestBrowserUI TestBrowserPermissions)
            ladybird_test("${target}.cpp" UI/Qt CUSTOM_MAIN ladybird_impl)
            ladybird_import_qt_plugin(${target} QOffscreenIntegrationPlugin)
            add_dependencies(${target} ladybird_build_resource_files ${ladybird_helper_processes})
            if (APPLE)
                target_compile_definitions(${target} PRIVATE LADYBIRD_BINARY_PATH="$<TARGET_FILE_DIR:ladybird>")
            endif()
        endforeach()

        if (APPLE)
            target_sources(TestBrowserUI PRIVATE TestVerticalTextCursorMac.mm)
            if (ENABLE_ADDRESS_SANITIZER)
                # When AppKit loads the cursor image, ASan's strict string checks read past CoreGraphics' strndup length.
                set_tests_properties(TestBrowserUI PROPERTIES ENVIRONMENT_MODIFICATION "ASAN_OPTIONS=string_append::strict_string_checks=0")
            endif()
        endif()

        add_test(NAME TestBrowserWithoutLocationSource COMMAND TestBrowserPermissions initial_geolocation_permission)
        set_tests_properties(TestBrowserWithoutLocationSource PROPERTIES ENVIRONMENT "LADYBIRD_TEST_NO_LOCATION_SOURCE=1")

        target_sources(TestUIQt PRIVATE TestNewPrivateWindow.cpp)
        set_property(SOURCE TestNewPrivateWindow.cpp APPEND PROPERTY COMPILE_DEFINITIONS LADYBIRD_EXECUTABLE="$<TARGET_FILE:ladybird>")
        add_dependencies(TestUIQt ladybird)
    endif()
endif()

if (APPLE)
    target_sources(TestUIQt PRIVATE TestMacWindow.mm)
    ladybird_test("TestAppKitView.mm" UI/Qt LIBS ladybird_impl)

    add_library(NativeTextEditingTestMain OBJECT
        NativeTextEditingTestMain.mm
        "${LADYBIRD_SOURCE_DIR}/Libraries/LibTest/AssertionHandler.cpp"
    )
    target_link_libraries(NativeTextEditingTestMain PRIVATE AK LibTest "-framework AppKit")
    ladybird_test("TestNativeTextEditingBindings.mm" UI/Qt
        NO_TEST
        CUSTOM_MAIN "$<TARGET_OBJECTS:NativeTextEditingTestMain>"
        LIBS LibWebCommon Qt::Widgets "-framework AppKit"
    )
    foreach(mode default custom)
        ladybird_python_test(run-native-text-editing-tests.py
            NAME TestNativeTextEditingBindings-${mode}
            ARGS $<TARGET_FILE:TestNativeTextEditingBindings> ${mode})
    endforeach()
endif()

# The tests link Sparkle through ladybird_impl, but run from the build directory rather than from the app bundle that
# carries Sparkle.framework, so they find it where vcpkg installed it.
if (APPLE AND LADYBIRD_ENABLE_SPARKLE)
    find_package(unofficial-sparkle CONFIG REQUIRED)
    get_target_property(sparkle_framework unofficial::sparkle::Sparkle IMPORTED_LOCATION)
    get_filename_component(sparkle_frameworks_directory "${sparkle_framework}" DIRECTORY)
    set_property(TARGET TestUIQt TestEventLoopImplementation TestFullscreenDebounce TestAppKitView
        APPEND PROPERTY BUILD_RPATH "${sparkle_frameworks_directory}")
    foreach(target IN ITEMS TestBrowserUI TestBrowserPermissions)
        if (TARGET ${target})
            set_property(TARGET ${target} APPEND PROPERTY BUILD_RPATH "${sparkle_frameworks_directory}")
        endif()
    endforeach()
endif()
