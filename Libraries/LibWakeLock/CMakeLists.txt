if (APPLE)
    set(SOURCES
        DisplaySleepInhibitorIOKit.cpp
        SystemSleepInhibitorIOKit.cpp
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
endif()
