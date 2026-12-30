set(SOURCES
    AddressInfoVector.cpp
    ArgsParser.cpp
    ConfigFile.cpp
    CrashReportData.cpp
    DirIterator.cpp
    Directory.cpp
    DirectoryEntry.cpp
    ElapsedTimer.cpp
    Environment.cpp
    EventLoop.cpp
    EventLoopFFI.cpp
    EventLoopImplementation.cpp
    EventReceiver.cpp
    File.cpp
    GeolocationAuthorization.cpp
    GeolocationProvider.cpp
    ImmutableBytes.cpp
    InheritedHandles.cpp
    MimeData.cpp
    Notifier.cpp
    Platform/ProcessPriority.cpp
    Platform/ThreadQoS.cpp
    Resource.cpp
    ResourceImplementation.cpp
    ResourceImplementationFile.cpp
    RustProcessState.cpp
    SharedVersion.cpp
    SocketAddress.cpp
    StandardPaths.cpp
    StatsLog.cpp
    ThreadEventQueue.cpp
    Timer.cpp
    TimeZone.cpp
    Version.cpp
)

if (APPLE)
    list(APPEND SOURCES GeolocationProviderCoreLocation.mm)
    set_source_files_properties(GeolocationProviderCoreLocation.mm PROPERTIES COMPILE_FLAGS "-fobjc-arc")
else()
    list(APPEND SOURCES GeolocationProviderUnimplemented.cpp)
endif()

if (WIN32)
    list(APPEND SOURCES
        AccessBroker.cpp
        AnonymousBufferWindows.cpp
        EventLoopImplementationWindows.cpp
        FileWindows.cpp
        HandleWindows.cpp
        LocalServerWindows.cpp
        MappedFileWindows.cpp
        ProcessWindows.cpp
        SocketWindows.cpp
        SystemWindows.cpp
        TCPServerWindows.cpp
        UDPServerWindows.cpp
    )
else()
    list(APPEND SOURCES
        AnonymousBuffer.cpp
        EventLoopImplementationUnix.cpp
        FilePosix.cpp
        Handle.cpp
        LocalServer.cpp
        MappedFile.cpp
        Process.cpp
        Socket.cpp
        System.cpp
        TCPServer.cpp
        UDPServer.cpp
    )
endif()

if (LADYBIRD_PGO_GENERATE)
    list(APPEND SOURCES ProcessProfileCounters.cpp)
endif()

include(CheckIncludeFile)

check_include_file(sys/inotify.h HAVE_INOTIFY)

if (HAVE_INOTIFY)
    list(APPEND SOURCES FileWatcherInotify.cpp)
else()
    list(APPEND SOURCES FileWatcherUnimplemented.cpp)
endif()

if (LINUX)
    list(APPEND SOURCES Zygote.cpp)
endif()

# FIXME: Implement MemoryPressure for *BSD
if (LINUX)
    list(APPEND SOURCES Platform/MemoryPressureLinux.cpp)
elseif (APPLE AND NOT IOS)
    list(APPEND SOURCES Platform/MemoryPressureMacOS.cpp)
elseif (WIN32)
    list(APPEND SOURCES Platform/MemoryPressureWindows.cpp)
else ()
    list(APPEND SOURCES Platform/MemoryPressureUnimplemented.cpp)
endif()

# FIXME: Implement ProcessStatistics for *BSD
if (LINUX)
    list(APPEND SOURCES Platform/ProcessStatisticsLinux.cpp)
elseif (APPLE AND NOT IOS)
    list(APPEND SOURCES Platform/ProcessStatisticsMach.cpp)
elseif (WIN32)
    list(APPEND SOURCES Platform/ProcessStatisticsWindows.cpp)
else ()
    list(APPEND SOURCES Platform/ProcessStatisticsUnimplemented.cpp)
endif()

if (APPLE AND NOT IOS)
    list(APPEND SOURCES Platform/MainDispatchQueueMacOS.mm)
    list(APPEND SOURCES Platform/TaskRoleMacOS.cpp)
endif()

if (LINUX OR BSD)
    list(APPEND SOURCES TimeZoneWatcherUnix.cpp)
elseif (APPLE AND NOT IOS)
    list(APPEND SOURCES TimeZoneWatcherMacOS.mm)
elseif (WIN32)
    list(APPEND SOURCES TimeZoneWatcherWindows.cpp)
else()
    list(APPEND SOURCES TimeZoneWatcherUnimplemented.cpp)
endif()

if (APPLE OR CMAKE_SYSTEM_NAME STREQUAL "GNU")
    list(APPEND SOURCES MachPort.cpp)
endif()

if (APPLE)
    list(APPEND SOURCES IOSurface.cpp)
    list(APPEND SOURCES Platform/ScopedAutoreleasePoolMacOS.mm)
endif()

import_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME libcore_rust FEATURES ffi)

ladybird_lib(LibCore core EXPLICIT_SYMBOL_EXPORT)
target_link_libraries(LibCore PRIVATE Threads::Threads LibUnicode LibTextCodec libcore_rust)

# Development builds are in no stage of development, and leave it out of their product name.
set(browser_is_release_build 0)
set(browser_is_final_release 0)
if (NOT LADYBIRD_VERSION STREQUAL "")
    set(browser_is_release_build 1)
    set(browser_release_stage "${LADYBIRD_RELEASE_STAGE}")
    if (browser_release_stage STREQUAL "")
        set(browser_is_final_release 1)
    endif()
endif()
string(JOIN " " browser_product_name "${LADYBIRD_BROWSER_NAME}" ${browser_release_stage})
configure_file(BrowserVersion.h.in BrowserVersion.h @ONLY)
if (ENABLE_INSTALL_HEADERS)
    install(FILES "${CMAKE_CURRENT_BINARY_DIR}/BrowserVersion.h" COMPONENT Lagom_Development
        DESTINATION "${CMAKE_INSTALL_INCLUDEDIR}/LibCore")
endif()

if (${CMAKE_SYSTEM_NAME} MATCHES "NetBSD")
    # NetBSD has its shm_open and shm_unlink functions in librt so we need to link that
    target_link_libraries(LibCore PRIVATE rt)
endif()
if (${CMAKE_SYSTEM_NAME} MATCHES "SunOS")
    # Solaris has socket and networking related functions in two extra libraries
    target_link_libraries(LibCore PRIVATE nsl socket)
endif()
if (HAIKU)
    # Haiku has networking related functions in the network library
    target_link_libraries(LibCore PRIVATE network)
endif()

if (APPLE)
    target_link_libraries(LibCore PUBLIC "-framework CoreFoundation")
    target_link_libraries(LibCore PUBLIC "-framework CoreGraphics")
    target_link_libraries(LibCore PUBLIC "-framework CoreLocation")
    target_link_libraries(LibCore PUBLIC "-framework CoreServices")
    target_link_libraries(LibCore PUBLIC "-framework Foundation")
    target_link_libraries(LibCore PUBLIC "-framework IOSurface")
endif()

if (WIN32)
    target_link_libraries(LibCore PRIVATE ntdll.dll)
    ladybird_delay_load(LibCore ole32.dll shell32.dll user32.dll)
    find_path(DIRENT_INCLUDE_DIR dirent.h REQUIRED)
    target_include_directories(LibCore PRIVATE ${DIRENT_INCLUDE_DIR})
endif()

if (ANDROID)
    target_link_libraries(LibCore PRIVATE log)
endif()

if ((APPLE AND NOT IOS) OR LINUX)
    target_sources(LibCore PRIVATE CrashHandler.cpp CrashHandlerPOSIX.cpp)
elseif (WIN32)
    target_sources(LibCore PRIVATE CrashHandler.cpp CrashHandlerWindows.cpp CrashReportDataWindows.cpp)
else()
    target_sources(LibCore PRIVATE CrashHandlerUnimplemented.cpp)
endif()

test_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME libcore_rust)
