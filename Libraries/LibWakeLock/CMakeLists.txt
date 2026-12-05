if (APPLE)
    set(SOURCES
        DisplaySleepInhibitorIOKit.cpp
        SystemSleepInhibitorIOKit.cpp
    )
elseif ((LINUX AND NOT ANDROID) OR CMAKE_SYSTEM_NAME STREQUAL "FreeBSD")
    # The desktop's screen saver and power management, or the portal in front of them, are reached over the session bus.
    pkg_check_modules(DBUS REQUIRED IMPORTED_TARGET dbus-1)
    set(SOURCES
        DisplaySleepInhibitorFreedesktop.cpp
        FreedesktopInhibitor.cpp
        SystemSleepInhibitorFreedesktop.cpp
    )
elseif (WIN32)
    set(SOURCES
        DisplaySleepInhibitorWindows.cpp
        SystemSleepInhibitorWindows.cpp
    )
else()
    set(SOURCES
        DisplaySleepInhibitorNoOp.cpp
        SystemSleepInhibitorNoOp.cpp
    )
endif()

ladybird_lib(LibWakeLock wakelock)

if (APPLE)
    target_link_libraries(LibWakeLock PRIVATE "-framework CoreFoundation" "-framework IOKit")
elseif ((LINUX AND NOT ANDROID) OR CMAKE_SYSTEM_NAME STREQUAL "FreeBSD")
    target_link_libraries(LibWakeLock PRIVATE LibCore LibThreading PkgConfig::DBUS)
endif()
