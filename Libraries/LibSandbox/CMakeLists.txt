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
        ComCallersWindows.cpp
        LaunchWindows.cpp
        PathMarksWindows.cpp
        ReadablePathsWindows.cpp
        SandboxWindows.cpp
        TokenWindows.cpp
    )
endif()

ladybird_lib(LibSandbox sandbox)

target_link_libraries(LibSandbox PRIVATE LibCore)

if (WIN32)
    # What a new process is passed is only reachable through what ntdll exports.
    target_link_libraries(LibSandbox PRIVATE ntdll.dll)
    # Only Hub says who may call its COM objects, and ole32.dll would attach every helper to the window system.
    ladybird_delay_load(LibSandbox ole32.dll user32.dll)
endif()
