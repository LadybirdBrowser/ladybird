set(CMAKE_AUTOMOC ON)
set(CMAKE_AUTORCC ON)
set(CMAKE_AUTOUIC ON)

if (LINUX AND NOT ANDROID)
    find_package(PkgConfig REQUIRED)
    pkg_check_modules(GIO REQUIRED IMPORTED_TARGET gio-2.0 gio-unix-2.0)
    # Without the Wayland client library, a tab dragged out of a window does not take a window along with it.
    pkg_check_modules(WAYLAND_CLIENT IMPORTED_TARGET wayland-client)
    # The Wayland scanner is used for external activation, direct page presentation and pointer lock.
    pkg_check_modules(WAYLAND_SCANNER wayland-scanner)
    pkg_check_modules(XSCRNSAVER IMPORTED_TARGET xscrnsaver)
    pkg_check_modules(XCB_ICCCM REQUIRED IMPORTED_TARGET xcb-icccm)
endif()

add_library(ladybird_impl STATIC
    AllTabsPopover.cpp
    Application.cpp
    ApplicationActions.cpp
    Autocomplete.cpp
    BackgroundTabLoader.cpp
    BookmarkDialog.cpp
    BookmarkPopover.cpp
    Bookmarks.cpp
    BookmarksBar.cpp
    BookmarksPage.cpp
    DownloadPresentation.cpp
    DownloadsPage.cpp
    BrowserWindow.cpp
    CardDialog.cpp
    ChromeStyle.cpp
    CompositorLayersWindow.cpp
    ContextMenus.cpp
    CrashReportReviewWidget.cpp
    DevToolsBanner.cpp
    DevToolsPage.cpp
    DevToolsPane.cpp
    DevToolsWindow.cpp
    DialogLifetime.cpp
    DisplaySourcePicker.cpp
    DockedPanel.cpp
    ElidedLabel.cpp
    EventLoopImplementationQt.cpp
    EventLoopImplementationQtEventTarget.cpp
    ExtensionInstall.cpp
    ExtensionPopover.cpp
    ExtensionSidePanel.cpp
    ExtensionWindow.cpp
    FeedbackPopover.cpp
    FindInPageWidget.cpp
    HiddenPageSizing.cpp
    HistoryPage.cpp
    HubConnection.cpp
    HubWindow.cpp
    Icon.cpp
    InputMethodUtils.cpp
    JavaScriptDialog.cpp
    LadybirdButton.cpp
    LocationEdit.cpp
    Menu.cpp
    NativeTextEditingLineEdit.cpp
    NativeWindowContainer.cpp
    NotificationBar.cpp
    PageCard.cpp
    PageCover.cpp
    PageDialogs.cpp
    PerformanceMonitorWidget.cpp
    PageHost.cpp
    PagePrompts.cpp
    PasskeyPopover.cpp
    PermissionPromptPopover.cpp
    PictureInPictureWindow.cpp
    PlainText.cpp
    Popover.cpp
    ProcessManagerWindow.cpp
    RemoteDownloads.cpp
    RemoteView.cpp
    ReportReview.cpp
    ScreenshotSelectionOverlay.cpp
    ScreenshotViewer.cpp
    SessionHistorySnapshotStorage.cpp
    SessionStore.cpp
    SelectDropdown.cpp
    SidebarReveal.cpp
    SiteSettingsPopover.cpp
    StringUtils.cpp
    SuggestionProvider.cpp
    SystemAppearance.cpp
    SystemIdleTime.cpp
    SystemPrompt.cpp
    Tab.cpp
    TabBar.cpp
    Theme.cpp
    VersionPage.cpp
    WaylandPointerLock.cpp
    WebCompatReportReview.cpp
    WebContentView.cpp
    WheelInput.cpp
    WebUIPage.cpp
    WindowCloseCoordinator.cpp
    WindowControlButton.cpp
    WindowControlsReveal.cpp
    WindowScreenObserver.cpp
    WindowToolbar.cpp
)
if (NOT APPLE AND NOT ANDROID)
    target_sources(ladybird_impl PRIVATE
        AccessibilityInterface.cpp
        SwipeNavigation.cpp
    )
endif()

target_link_libraries(ladybird_impl PUBLIC Qt::Core Qt::Gui Qt::Widgets)
target_link_libraries(ladybird_impl PRIVATE LibDatabase LibFileSystem LibUnicode)

if (TARGET Qt6::Positioning)
    target_sources(ladybird_impl PRIVATE GeolocationProviderQt.cpp GeolocationProviderQt.h)
    target_link_libraries(ladybird_impl PUBLIC Qt::Positioning)
    target_compile_definitions(ladybird_impl PUBLIC LADYBIRD_QT_HAVE_POSITIONING=1)
endif()

if (LINUX AND NOT ANDROID)
    target_sources(ladybird_impl PRIVATE DefaultBrowserLinux.cpp ExternalURLActivationToken.cpp ExternalURLHandler.cpp VerticalTextCursorLinux.cpp X11Window.cpp X11Window.h)
    target_link_libraries(ladybird_impl PRIVATE LibThreading Qt::DBus PkgConfig::GIO PkgConfig::XCB_ICCCM)
    if (XSCRNSAVER_FOUND)
        target_link_libraries(ladybird_impl PRIVATE PkgConfig::XSCRNSAVER)
        target_compile_definitions(ladybird_impl PRIVATE LADYBIRD_HAS_XSCREENSAVER)
    endif()
    if (WAYLAND_CLIENT_FOUND)
        target_sources(ladybird_impl PRIVATE WaylandWindow.cpp WaylandWindow.h)
        target_link_libraries(ladybird_impl PRIVATE PkgConfig::WAYLAND_CLIENT)
        target_compile_definitions(ladybird_impl PUBLIC LADYBIRD_HAS_WAYLAND_CLIENT)
    endif()

    if (WAYLAND_CLIENT_FOUND AND WAYLAND_SCANNER_FOUND)
        pkg_get_variable(WAYLAND_SCANNER_EXECUTABLE wayland-scanner wayland_scanner)

        # xdg-activation-v1.xml comes from the wayland-protocols:
        # https://github.com/wayland-mirror/wayland-protocols/blob/1.41/staging/xdg-activation/xdg-activation-v1.xml
        # pointer-constraints-unstable-v1.xml and relative-pointer-unstable-v1.xml come from the wayland-protocols:
        # https://github.com/wayland-mirror/wayland-protocols/blob/1.41/unstable/pointer-constraints/pointer-constraints-unstable-v1.xml
        # https://github.com/wayland-mirror/wayland-protocols/blob/1.41/unstable/relative-pointer/relative-pointer-unstable-v1.xml
        set(wayland_protocols xdg-activation-v1 pointer-constraints-unstable-v1 relative-pointer-unstable-v1)
        if (USE_VULKAN_DMABUF_IMAGES)
            list(APPEND wayland_protocols linux-dmabuf-v1 presentation-time viewporter)
        endif()

        foreach(protocol IN LISTS wayland_protocols)
            set(protocol_xml "${CMAKE_CURRENT_SOURCE_DIR}/Protocols/${protocol}.xml")
            set(protocol_header "${CMAKE_CURRENT_BINARY_DIR}/${protocol}-client-protocol.h")
            set(protocol_code "${CMAKE_CURRENT_BINARY_DIR}/${protocol}-protocol.c")
            add_custom_command(
                OUTPUT "${protocol_header}"
                COMMAND "${WAYLAND_SCANNER_EXECUTABLE}" client-header "${protocol_xml}" "${protocol_header}"
                DEPENDS "${protocol_xml}"
                VERBATIM
            )
            add_custom_command(
                OUTPUT "${protocol_code}"
                COMMAND "${WAYLAND_SCANNER_EXECUTABLE}" private-code "${protocol_xml}" "${protocol_code}"
                DEPENDS "${protocol_xml}"
                VERBATIM
            )
            target_sources(ladybird_impl PRIVATE "${protocol_header}" "${protocol_code}")
        endforeach()

        target_sources(ladybird_impl PRIVATE WaylandRegistry.cpp WaylandRegistry.h)
        target_include_directories(ladybird_impl PRIVATE "${CMAKE_CURRENT_BINARY_DIR}")
        target_compile_definitions(ladybird_impl PRIVATE LADYBIRD_HAS_WAYLAND_ACTIVATION)
    endif()

    if (WAYLAND_CLIENT_FOUND AND WAYLAND_SCANNER_FOUND AND USE_VULKAN_DMABUF_IMAGES)
        target_sources(ladybird_impl PRIVATE
            WaylandGpu.cpp
            WaylandGpu.h
            WaylandPageSurface.cpp
            WaylandPageSurface.h
        )
        target_compile_definitions(ladybird_impl PUBLIC LADYBIRD_HAS_WAYLAND_GPU_QUERY)
    else()
        message(WARNING "Building without the Wayland page surface. Pages on Wayland will use a fallback that can fall "
            "behind the window as it resizes. The page surface needs the wayland-client and wayland-scanner pkg-config "
            "modules (libwayland-dev on Debian and Ubuntu), Vulkan and glslangValidator.")
    endif()
endif()

if (APPLE)
    target_sources(ladybird_impl PRIVATE
        ApplicationIcon.mm
        CaptureAuthorizerMacOS.mm
        Conversions.mm
        DefaultBrowserMacOS.mm
        DictionaryLookup.mm
        ExternalURLHandler.mm
        LaunchURLsMacOS.cpp
        LadybirdAccessibilityElement.mm
        MacWindow.mm
        MacWindowFocus.mm
        NativeTextEditingBindings.mm
        Menu.mm
        PageHostMac.mm
        PlatformColorsMac.mm
        PlaybackSpeedMenuItemMac.mm
        ScrollbarPreferencesMac.mm
        SpellCheckerMac.mm
        SystemAppearanceMac.mm
        TranslateIconMac.mm
        VerticalTextCursorMac.mm
        WebContentViewAccessibility.mm
        WebContentViewMac.mm
    )
    target_link_libraries(ladybird_impl PRIVATE Qt::GuiPrivate "-framework ApplicationServices" "-framework AVFoundation" "-framework Carbon" "-framework Cocoa" "-framework CoreServices" "-framework IOSurface" "-framework QuartzCore")
    set_source_files_properties(
        CaptureAuthorizerMacOS.mm
        DefaultBrowserMacOS.mm
        LadybirdAccessibilityElement.mm
        PlatformColorsMac.mm
        PlaybackSpeedMenuItemMac.mm
        SoftwareUpdaterMac.mm
        SpellCheckerMac.mm
        TranslateIconMac.mm
        TranslatorMac.mm
        VerticalTextCursorMac.mm
        WebContentViewAccessibility.mm
        PROPERTIES COMPILE_FLAGS "-fobjc-arc"
    )

    if (LADYBIRD_ENABLE_SPARKLE)
        find_package(unofficial-sparkle CONFIG REQUIRED)
        target_sources(ladybird_impl PRIVATE SoftwareUpdaterMac.mm)
        target_link_libraries(ladybird_impl PRIVATE unofficial::sparkle::Sparkle)
        target_compile_definitions(ladybird_impl PUBLIC LADYBIRD_HAS_SPARKLE)
    endif()

    # The Translation framework has no Objective-C API, so the browser reaches it through a small Swift library. The
    # API it uses came in the macOS 26.4 SDK, and CMake builds Swift for one architecture at a time. So a build with an
    # older SDK, or a universal build, leaves the translator out, and the browser doesn't offer to translate pages.
    include(CheckLanguage)
    check_language(Swift)
    list(LENGTH CMAKE_OSX_ARCHITECTURES ladybird_architecture_count)
    set(ladybird_sdk "${CMAKE_OSX_SYSROOT}")
    if (NOT ladybird_sdk)
        set(ladybird_sdk macosx)
    endif()
    execute_process(COMMAND xcrun --sdk "${ladybird_sdk}" --show-sdk-version OUTPUT_VARIABLE ladybird_sdk_version OUTPUT_STRIP_TRAILING_WHITESPACE ERROR_QUIET)
    if (CMAKE_Swift_COMPILER AND ladybird_architecture_count LESS_EQUAL 1 AND ladybird_sdk_version VERSION_GREATER_EQUAL 26.4)
        set(ladybird_swift_architecture "${CMAKE_SYSTEM_PROCESSOR}")
        if (CMAKE_OSX_ARCHITECTURES)
            set(ladybird_swift_architecture "${CMAKE_OSX_ARCHITECTURES}")
        endif()
        set(CMAKE_Swift_COMPILER_TARGET "${ladybird_swift_architecture}-apple-macosx${CMAKE_OSX_DEPLOYMENT_TARGET}")
        if (POLICY CMP0157)
            cmake_policy(SET CMP0157 NEW)
        endif()
        enable_language(Swift)
        # NB: Whatever links the library keeps linking as C++, so it keeps the link options that only apply to C and C++
        #     links.
        set(CMAKE_Swift_LINKER_PREFERENCE_PROPAGATES OFF)
        add_library(ladybird_translation_service STATIC TranslationServiceMac.swift)
        target_sources(ladybird_impl PRIVATE TranslatorMac.mm)
        target_link_libraries(ladybird_impl PRIVATE ladybird_translation_service "-framework NaturalLanguage")
        target_compile_definitions(ladybird_impl PUBLIC LADYBIRD_HAS_TRANSLATOR)
        # The framework only exists from macOS 15, and the browser runs on older versions without it.
        target_link_options(ladybird_impl INTERFACE "LINKER:-weak_framework,Translation")
    else()
        message(STATUS "Building without page translation, which needs Swift, the macOS 26.4 SDK, and a single architecture")
    endif()
endif()

if (NOT APPLE AND USE_VULKAN_DMABUF_IMAGES)
    set(WEB_CONTENT_VIEW_LINUX_VERT_SHADER "${CMAKE_CURRENT_SOURCE_DIR}/Shaders/WebContentViewLinux.vert")
    set(WEB_CONTENT_VIEW_LINUX_FRAG_SHADER "${CMAKE_CURRENT_SOURCE_DIR}/Shaders/WebContentViewLinux.frag")
    set(WEB_CONTENT_VIEW_LINUX_VERT_SHADER_HEADER "${CMAKE_CURRENT_BINARY_DIR}/WebContentViewLinuxVertShader.h")
    set(WEB_CONTENT_VIEW_LINUX_FRAG_SHADER_HEADER "${CMAKE_CURRENT_BINARY_DIR}/WebContentViewLinuxFragShader.h")

    add_custom_command(
        OUTPUT "${WEB_CONTENT_VIEW_LINUX_VERT_SHADER_HEADER}"
        COMMAND ${CMAKE_COMMAND}
            -DLOG=${CMAKE_CURRENT_BINARY_DIR}/glslang-webcontent-vert.log
            -P "${LADYBIRD_SOURCE_DIR}/Meta/CMake/run_quiet.cmake"
            --
            "${GLSLANG_VALIDATOR}"
            -V
            --vn webcontent_vert_shader_spv
            -o "${WEB_CONTENT_VIEW_LINUX_VERT_SHADER_HEADER}"
            "${WEB_CONTENT_VIEW_LINUX_VERT_SHADER}"
        DEPENDS "${WEB_CONTENT_VIEW_LINUX_VERT_SHADER}"
        VERBATIM
    )
    add_custom_command(
        OUTPUT "${WEB_CONTENT_VIEW_LINUX_FRAG_SHADER_HEADER}"
        COMMAND ${CMAKE_COMMAND}
            -DLOG=${CMAKE_CURRENT_BINARY_DIR}/glslang-webcontent-frag.log
            -P "${LADYBIRD_SOURCE_DIR}/Meta/CMake/run_quiet.cmake"
            --
            "${GLSLANG_VALIDATOR}"
            -V
            --vn webcontent_frag_shader_spv
            -o "${WEB_CONTENT_VIEW_LINUX_FRAG_SHADER_HEADER}"
            "${WEB_CONTENT_VIEW_LINUX_FRAG_SHADER}"
        DEPENDS "${WEB_CONTENT_VIEW_LINUX_FRAG_SHADER}"
        VERBATIM
    )
    add_custom_target(generate_web_content_view_linux_shaders
        DEPENDS
            "${WEB_CONTENT_VIEW_LINUX_VERT_SHADER_HEADER}"
            "${WEB_CONTENT_VIEW_LINUX_FRAG_SHADER_HEADER}"
    )

    target_sources(ladybird_impl PRIVATE
        PageHostLinux.cpp
        WebContentViewLinux.cpp
        "${WEB_CONTENT_VIEW_LINUX_VERT_SHADER_HEADER}"
        "${WEB_CONTENT_VIEW_LINUX_FRAG_SHADER_HEADER}"
    )
    target_include_directories(ladybird_impl PRIVATE "${CMAKE_CURRENT_BINARY_DIR}")
    target_link_libraries(ladybird_impl PRIVATE Vulkan::Vulkan)
    add_dependencies(ladybird_impl generate_web_content_view_linux_shaders)
endif()

if (HAS_DIRECTX)
    target_sources(ladybird_impl PRIVATE FloatingSurfaceLayerWindows.cpp PageHostWindows.cpp)
    target_link_libraries(ladybird_impl PRIVATE d3d11 dcomp dxgi)
endif()

if (WIN32)
    target_sources(ladybird_impl PRIVATE CaptureAuthorizerWindows.cpp DefaultBrowserWindows.cpp DisplaySourcesWindows.cpp ExternalURLHandlerWindows.cpp SpellCheckerWindows.cpp TouchpadGesturesWindows.cpp UpdateInstallerWindows.cpp WindowsAssociations.cpp)
    target_link_libraries(ladybird_impl PRIVATE advapi32 crypt32 dwmapi runtimeobject shlwapi version wintrust)
else()
    target_sources(ladybird_impl PRIVATE DisplaySources.cpp)
endif()

if (LINUX AND LADYBIRD_ENABLE_UPDATE_CHECK)
    target_sources(ladybird_impl PRIVATE UpdateInstallerLinux.cpp)
elseif (NOT WIN32)
    target_sources(ladybird_impl PRIVATE UpdateInstaller.cpp)
endif()

qt_add_executable(ladybird main.cpp ladybird.qrc)
target_link_libraries(ladybird PRIVATE ladybird_impl)

if (LINUX AND (LADYBIRD_BUILD_QT OR LADYBIRD_BUNDLED_QT))
    target_compile_definitions(ladybird PRIVATE LADYBIRD_BUNDLED_QT)
endif()

if (LINUX AND TARGET TestUIQt)
    # TestUIQt also launches the browser offscreen. Static Qt needs the plugin in both executables.
    ladybird_import_qt_plugin(ladybird QOffscreenIntegrationPlugin)
endif()

if (LINUX AND NOT BUILD_SHARED_LIBS AND NOT (ENABLE_ADDRESS_SANITIZER OR ENABLE_MEMORY_SANITIZER OR ENABLE_THREAD_SANITIZER OR ENABLE_UNDEFINED_SANITIZER))
    target_link_options(ladybird PRIVATE "LINKER:--exclude-libs=ALL")
endif()

create_ladybird_bundle(ladybird)

if (WIN32)
    ladybird_windows_bin(ladybird MANIFEST "${CMAKE_CURRENT_SOURCE_DIR}/ladybird.manifest")
    qt_generate_deploy_script(
        TARGET ladybird
        OUTPUT_SCRIPT ladybird_deploy_script
        CONTENT "
qt_deploy_runtime_dependencies(
    EXECUTABLE $<TARGET_FILE:ladybird>
    PLUGINS_DIR $<TARGET_FILE_DIR:ladybird>
    NO_TRANSLATIONS
)
")

    add_custom_command(TARGET ladybird POST_BUILD
        COMMAND ${CMAKE_COMMAND}
            -DLOG=${CMAKE_CURRENT_BINARY_DIR}/ladybird-qt-deploy.log
            -P "${LADYBIRD_SOURCE_DIR}/Meta/CMake/run_quiet.cmake"
            --
            ${CMAKE_COMMAND}
            -P ${ladybird_deploy_script}
        COMMAND_EXPAND_LISTS
    )
endif()
