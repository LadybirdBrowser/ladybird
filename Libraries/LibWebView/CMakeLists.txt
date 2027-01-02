set(SOURCES
    AccessibilityTreeManager.cpp
    Application.cpp
    ApplyHistoryStep.cpp
    AudioServerActivity.cpp
    AudioServerControlClient.cpp
    AuthenticationStore.cpp
    BluetoothAdvertScanner.cpp
    Autocomplete.cpp
    AutocompleteMuxer.cpp
    AutocompleteRanker.cpp
    AutocompleteService.cpp
    BlobURLStore.cpp
    BookmarkStore.cpp
    BrowsingSession.cpp
    CameraServerControlClient.cpp
    CanonicalBrowsingContext.cpp
    CanonicalBrowsingContextGroup.cpp
    CanonicalDocument.cpp
    CanonicalEnvironmentSettingsObject.cpp
    CanonicalNavigable.cpp
    CanonicalSessionHistoryEntry.cpp
    CanonicalTraversable.cpp
    CanonicalWindow.cpp
    BrowserProcess.cpp
    CompositorClient.cpp
    CompositorContextNesting.cpp
    CompositorPresentationClient.cpp
    CookieJar.cpp
    CrashReport.cpp
    CrashReportOutbox.cpp
    CrashReportReview.cpp
    CrashReportStore.cpp
    CrashReportSubmission.cpp
    DevToolsSiteStore.cpp
    DisplayCaptureManager.cpp
    DownloadRequestContext.cpp
    DownloadStore.cpp
    Extension.cpp
    ExtensionActions.cpp
    ExtensionBackgroundPage.cpp
    ExtensionBookmarks.cpp
    ExtensionBrowsingData.cpp
    ExtensionContentScripts.cpp
    ExtensionCookies.cpp
    ExtensionDownloads.cpp
    ExtensionIdentity.cpp
    ExtensionIdle.cpp
    ExtensionPlaces.cpp
    ExtensionPopup.cpp
    ExtensionPorts.cpp
    ExtensionRegistry.cpp
    ExtensionSidebar.cpp
    ExtensionMenus.cpp
    ExtensionNativeApplication.cpp
    ExtensionOmnibox.cpp
    ExtensionTabs.cpp
    ExtensionTheme.cpp
    ExtensionToolbarIcons.cpp
    ExtensionWebNavigation.cpp
    ExtensionWebRequests.cpp
    ExternalURLHandler.cpp
    FaviconStore.cpp
    FetchController.cpp
    FileDownloader.cpp
    FileSystemStore.cpp
    GamepadManager.cpp
    HeadlessWebView.cpp
    HelperProcess.cpp
    HistoryDebug.cpp
    HistoryStore.cpp
    HSTSStore.cpp
    ImageDecoderControlClient.cpp
    ImageDecoderManager.cpp
    IsolationKey.cpp
    LingeringIndicator.cpp
    MediaSessionCoordinator.cpp
    NavigationLoader.cpp
    NavigationParamsCreation.cpp
    NavigationRequest.cpp
    Omnibox.cpp
    OmniboxEngagement.cpp
    NotificationAttribution.cpp
    NotificationFreedesktopArguments.cpp
    NotificationManager.cpp
    NowPlayingInfo.cpp
    PageBackingStores.cpp
    PageHost.cpp
    PageKeeper.cpp
    PageSnapshotList.cpp
    PageTranslation.cpp
    PartitionedRequestServerClient.cpp
    PictureInPictureManager.cpp
    PictureInPictureWindow.cpp
    Passkeys.cpp
    PendingFileRemovals.cpp
    PermissionManager.cpp
    PlatformAuthenticatorBackend.cpp
    PlatformFeatureDecisions.cpp
    Process.cpp
    ProcessManager.cpp
    ProcessResponsiveness.cpp
    ProcessSnapshot.cpp
    TabDiscarder.cpp
    TabIndicators.cpp
    TabPerformanceStats.cpp
    TabPerformanceMonitor.cpp
    ProcessMonitor.cpp
    Profile.cpp
    RecentLossCounter.cpp
    ReportSubmission.cpp
    RecordingNotificationBackend.cpp
    RequestServerManager.cpp
    RequestServerSiteBindings.cpp
    ScreenCaptureServerControlClient.cpp
    SearchEngine.cpp
    ServiceWorkerCacheStorage.cpp
    ServiceWorkerCacheStore.cpp
    ServiceWorkerNavigationBody.cpp
    ServiceWorkerNavigationPreload.cpp
    ServiceWorkerRegistry.cpp
    ServiceWorkerScriptFetch.cpp
    ServiceWorkerStore.cpp
    ServiceWorkerStoredFiles.cpp
    ServiceWorkerStoredValues.cpp
    SessionHistory.cpp
    SessionHistoryTraversalQueue.cpp
    Settings.cpp
    SharedWorkerScriptFetch.cpp
    SiteCompatibility.cpp
    IndexedDBRegistry.cpp
    IndexedDBStore.cpp
    StorageAreaRegistry.cpp
    StorageJar.cpp
    SystemCertificates.cpp
    SystemDescription.cpp
    SystemProbeClient.cpp
    TestSpellChecker.cpp
    TestTranslator.cpp
    Translator.cpp
    URL.cpp
    UpdateCheck.cpp
    UserAgent.cpp
    Utilities.cpp
    VideoDecoderServerControlClient.cpp
    ViewImplementation.cpp
    WebCompatReport.cpp
    WebContentClient.cpp
    WebContentPage.cpp
    WebContentTestClient.cpp
    WebDriverBiDi.cpp
    WebDriverBiDiNetwork.cpp
    WebDriverBiDiNetworkEvents.cpp
    WebDriverBrowserConnection.cpp
    WebLockRegistry.cpp
    WebUI.cpp
    WebUI/AboutUI.cpp
    WebUI/ApplicationWebUI.cpp
    WebUI/CertificateUI.cpp
    WebUI/CrashReportsUI.cpp
    WebUI/ExtensionsUI.cpp
    WebUI/SupportUI.cpp
    WebUI/SettingsUI.cpp
    WebWorkerClient.cpp
    WorkerAgentManager.cpp
)

if (APPLE)
    list(APPEND SOURCES
        BluetoothAdvertScannerMacOS.mm
        CrashReportPOSIX.cpp
        FidoHIDDeviceMacOS.cpp
        MediaSessionPlatformBackendMacOS.mm
        NotificationBackendMacOS.mm
        PlatformAuthenticatorBackendMacOS.mm
        ProcessReaper.cpp
        QuarantineMacOS.mm
        StringConversionsMacOS.mm
    )
    set_source_files_properties(BluetoothAdvertScannerMacOS.mm MediaSessionPlatformBackendMacOS.mm NotificationBackendMacOS.mm PlatformAuthenticatorBackendMacOS.mm QuarantineMacOS.mm StringConversionsMacOS.mm PROPERTIES COMPILE_FLAGS "-fobjc-arc")
elseif (LINUX)
    list(APPEND SOURCES AudioDaemonSocket.cpp BluetoothAdvertScannerLinux.cpp CameraDaemonSocket.cpp CrashReportPOSIX.cpp CrashSymbolizerClient.cpp FidoHIDDeviceLinux.cpp PlatformAuthenticatorBackendLinux.cpp)
endif()

if (NOT WIN32)
    list(APPEND SOURCES TerminalWebView.cpp)
else()
    list(APPEND SOURCES CrashReportWindows.cpp HelperOutputRelay.cpp MediaSessionPlatformBackendWindows.cpp ZoneIdentifierWindows.cpp)
endif()

if (LINUX OR CMAKE_SYSTEM_NAME STREQUAL "FreeBSD")
    # Web notifications reach the desktop's notification daemon over the session bus, and a sandboxed browser's
    # positions and external URLs go through the desktop portals on it, as do the screens and windows that pages capture.
    # On Linux, the passkeys of the browser reach the keyring of the user over it too, and a passkey ceremony with a phone
    # reaches the Bluetooth daemon over the system bus.
    pkg_check_modules(DBUS REQUIRED IMPORTED_TARGET dbus-1)
    list(APPEND SOURCES DBusEventLoopConnection.cpp DesktopPortal.cpp GeolocationProviderPortal.cpp NotificationBackendFreedesktop.cpp ScreenCastPortal.cpp)
endif()

set(GENERATED_SOURCES ${CURRENT_LIB_GENERATED})

compile_ipc(UIProcessServer.ipc UIProcessServerEndpoint.h)
compile_ipc(UIProcessClient.ipc UIProcessClientEndpoint.h)
compile_ipc(../../Services/VideoDecoderServer/VideoDecoderServerControl.ipc ../../Services/VideoDecoderServer/VideoDecoderServerControlEndpoint.h)
compile_ipc(../../Services/VideoDecoderServer/VideoDecoderServerControlClient.ipc ../../Services/VideoDecoderServer/VideoDecoderServerControlClientEndpoint.h)
compile_ipc(../../Services/ScreenCaptureServer/ScreenCaptureServerControl.ipc ../../Services/ScreenCaptureServer/ScreenCaptureServerControlEndpoint.h)
compile_ipc(../../Services/ScreenCaptureServer/ScreenCaptureServerControlClient.ipc ../../Services/ScreenCaptureServer/ScreenCaptureServerControlClientEndpoint.h)

set(GENERATED_SOURCES
    ${GENERATED_SOURCES}
    ../../Services/AudioServer/AudioServerControlClientEndpoint.h
    ../../Services/AudioServer/AudioServerControlEndpoint.h
    ../../Services/CameraServer/CameraServerControlClientEndpoint.h
    ../../Services/CameraServer/CameraServerControlEndpoint.h
    ../../Services/ImageDecoder/ImageDecoderControlClientEndpoint.h
    ../../Services/ImageDecoder/ImageDecoderControlEndpoint.h
    ../../Services/RequestServer/RequestClientEndpoint.h
    ../../Services/RequestServer/RequestServerEndpoint.h
    ../../Services/ScreenCaptureServer/ScreenCaptureServerControlClientEndpoint.h
    ../../Services/ScreenCaptureServer/ScreenCaptureServerControlEndpoint.h
    ../../Services/VideoDecoderServer/VideoDecoderServerControlClientEndpoint.h
    ../../Services/VideoDecoderServer/VideoDecoderServerControlEndpoint.h
    UIProcessClientEndpoint.h
    UIProcessServerEndpoint.h
)

set(build_information_header "${CMAKE_CURRENT_BINARY_DIR}/BuildInformation.h")
set(build_information_stamp "${CMAKE_CURRENT_BINARY_DIR}/BuildInformation.stamp")
set(build_information_depfile "${CMAKE_CURRENT_BINARY_DIR}/BuildInformation.d")
set(build_information_generator "${LADYBIRD_SOURCE_DIR}/Meta/Generators/generate-build-information.py")

add_custom_command(
    COMMAND
        "${Python3_EXECUTABLE}" "${build_information_generator}"
        "${LADYBIRD_SOURCE_DIR}" "${CMAKE_BINARY_DIR}" "${build_information_header}"
        "${CMAKE_CXX_COMPILER_ID} ${CMAKE_CXX_COMPILER_VERSION}"
        --depfile "${build_information_depfile}"
        --stamp "${build_information_stamp}"
    COMMAND
        ${CMAKE_COMMAND} -E touch "${build_information_stamp}"
    DEPENDS
        "${build_information_generator}"
        "${LADYBIRD_BUILD_HEAD}"
        "${LADYBIRD_BUILD_HEAD_LOG}"
        "${CMAKE_BINARY_DIR}/CMakeCache.txt"
        "${CMAKE_BINARY_DIR}/compile_commands.json"
    DEPFILE "${build_information_depfile}"
    OUTPUT "${build_information_stamp}"
    BYPRODUCTS "${build_information_header}"
    VERBATIM
)
add_custom_target(generate_build_information DEPENDS ${build_information_stamp})

ladybird_lib(LibWebView webview EXPLICIT_SYMBOL_EXPORT)
add_dependencies(LibWebView generate_build_information)
if (LADYBIRD_ENABLE_UPDATE_CHECK)
    target_compile_definitions(LibWebView PUBLIC LADYBIRD_HAS_UPDATE_CHECK)

    set(LADYBIRD_ATTESTATION_PUBLIC_KEY "MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAERzejaRKImZCpzlASDV0p2pQaZwXwp9349G1N6AMPKujD2NsFtd3t3RoKe5iEQd9w+4QcakMw2mtzlpb4zTZO2g==" CACHE STRING "The public ECDSA key, in base64, that the attestations of releases are signed with")
    target_compile_definitions(LibWebView PRIVATE LADYBIRD_ATTESTATION_PUBLIC_KEY="${LADYBIRD_ATTESTATION_PUBLIC_KEY}")
endif()

target_link_libraries(LibWebView PUBLIC LibCompositing LibFetch LibPlatformFeatures LibSandbox LibWebCommon)
target_link_libraries(LibWebView PRIVATE LibAudio LibCamera LibCore LibCrypto LibDatabase LibDevTools LibFileSystem LibGfx LibHTTP LibImageDecoderClient LibIPC LibRequests LibMediaClient LibMediaCodecs LibUnicode LibURL LibTextCodec LibThreading LibWakeLock)

if (LINUX)
    # The build script of libdbus-sys looks for libdbus with pkg-config, which finds the one of vcpkg here.
    set(_libwebview_rust_environment ENVIRONMENT
        "PKG_CONFIG=${PKG_CONFIG_EXECUTABLE}"
        "PKG_CONFIG_PATH=${DBUS_LIBDIR}/pkgconfig")
endif()
import_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME libwebview_rust FEATURES allocator FFI_HEADER RustFFI.h
    ${_libwebview_rust_environment})
# The crate calls OpenSSL through libcrypto_rust, which leaves linking it to its users.
target_link_libraries(libwebview_rust INTERFACE OpenSSL::Crypto)
if (LINUX)
    target_link_libraries(libwebview_rust INTERFACE PkgConfig::DBUS)
endif()
target_link_libraries(LibWebView PRIVATE libwebview_rust)
if ((LINUX OR BSD) AND BUILD_SHARED_LIBS)
    # NB: The crate is an implementation detail of this library. Keep its symbols, including its copy of the Rust
    #     standard library, out of the dynamic symbol table, as ELF symbol interposition would otherwise let the other
    #     copies in the process bind to this one.
    target_link_options(LibWebView PRIVATE LINKER:--exclude-libs=liblibwebview_rust.a)
endif()
test_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME libwebview_rust LINKS_AK
    ${_libwebview_rust_environment})

get_target_property(_libwebview_rust_lib libwebview_rust IMPORTED_LOCATION)
set_property(SOURCE AuthenticationStore.cpp APPEND PROPERTY OBJECT_DEPENDS ${_libwebview_rust_lib})
set_property(SOURCE CrashReport.cpp APPEND PROPERTY OBJECT_DEPENDS ${_libwebview_rust_lib})
set_property(SOURCE CrashReportReview.cpp APPEND PROPERTY OBJECT_DEPENDS ${_libwebview_rust_lib})
set_property(SOURCE CrashReportSubmission.cpp APPEND PROPERTY OBJECT_DEPENDS ${_libwebview_rust_lib})
set_property(SOURCE DevToolsSiteStore.cpp APPEND PROPERTY OBJECT_DEPENDS ${_libwebview_rust_lib})
set_property(SOURCE FileDownloader.cpp APPEND PROPERTY OBJECT_DEPENDS ${_libwebview_rust_lib})
set_property(SOURCE Passkeys.cpp APPEND PROPERTY OBJECT_DEPENDS ${_libwebview_rust_lib})
set_property(SOURCE PermissionManager.cpp APPEND PROPERTY OBJECT_DEPENDS ${_libwebview_rust_lib})
set_property(SOURCE ReportSubmission.cpp APPEND PROPERTY OBJECT_DEPENDS ${_libwebview_rust_lib})
set_property(SOURCE Settings.cpp APPEND PROPERTY OBJECT_DEPENDS ${_libwebview_rust_lib})
set_property(SOURCE SystemDescription.cpp APPEND PROPERTY OBJECT_DEPENDS ${_libwebview_rust_lib})
set_property(SOURCE TerminalWebView.cpp APPEND PROPERTY OBJECT_DEPENDS ${_libwebview_rust_lib})
set_property(SOURCE UpdateCheck.cpp APPEND PROPERTY OBJECT_DEPENDS ${_libwebview_rust_lib})
set_property(SOURCE Utilities.cpp APPEND PROPERTY OBJECT_DEPENDS ${_libwebview_rust_lib})
set_property(SOURCE WebCompatReport.cpp APPEND PROPERTY OBJECT_DEPENDS ${_libwebview_rust_lib})
set_property(SOURCE WebUI/CrashReportsUI.cpp APPEND PROPERTY OBJECT_DEPENDS ${_libwebview_rust_lib})
set_property(SOURCE WebUI/SettingsUI.cpp APPEND PROPERTY OBJECT_DEPENDS ${_libwebview_rust_lib})
if (LINUX)
    set_property(SOURCE PlatformAuthenticatorBackendLinux.cpp APPEND PROPERTY OBJECT_DEPENDS ${_libwebview_rust_lib})
endif()

if (LINUX)
    # The connect broker asks the audio library where the daemon is before connecting a helper to it.
    include(audio)
    if (LADYBIRD_AUDIO_BACKEND STREQUAL "PULSE")
        target_compile_definitions(LibWebView PRIVATE HAVE_PULSEAUDIO=1)
        target_link_libraries(LibWebView PRIVATE PkgConfig::PULSEAUDIO)
    endif()
endif()

if (APPLE)
    target_link_libraries(LibWebView PRIVATE "-framework AppKit" "-framework CoreBluetooth" "-framework CoreServices" "-framework Foundation" "-framework IOKit" "-framework LocalAuthentication" "-framework MediaPlayer" "-framework Security" "-framework UserNotifications")
endif()

if (LINUX OR CMAKE_SYSTEM_NAME STREQUAL "FreeBSD")
    target_link_libraries(LibWebView PRIVATE PkgConfig::DBUS)
endif()

if (WIN32)
    target_link_libraries(LibWebView PRIVATE ntdll.dll runtimeobject)
endif()

# Third-party
if (HAS_FONTCONFIG)
    target_link_libraries(LibWebView PRIVATE Fontconfig::Fontconfig)
endif()

if (ENABLE_INSTALL_HEADERS)
    foreach(header ${GENERATED_SOURCES})
        get_filename_component(extension ${header} EXT)
        if (NOT "${extension}" STREQUAL ".h")
            continue()
        endif()

        get_filename_component(subdirectory ${header} DIRECTORY)
        string(REGEX REPLACE "^\\.\\./\\.\\./" "" subdirectory "${subdirectory}")

        install(FILES "${CMAKE_CURRENT_BINARY_DIR}/${header}" DESTINATION "${CMAKE_INSTALL_INCLUDEDIR}/${subdirectory}")
    endforeach()
endif()
