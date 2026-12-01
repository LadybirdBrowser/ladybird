set(SOURCES
    ConnectBroker.cpp
    Sandbox.cpp
)

if (LINUX)
    list(APPEND SOURCES
        FileBroker.cpp
        GpuDriverPaths.cpp
        Seccomp.cpp
    )
elseif (WIN32)
    list(APPEND SOURCES
        LaunchWindows.cpp
        ReadablePathsWindows.cpp
    )
endif()

ladybird_lib(LibSandbox sandbox)

target_link_libraries(LibSandbox PRIVATE LibCore)
