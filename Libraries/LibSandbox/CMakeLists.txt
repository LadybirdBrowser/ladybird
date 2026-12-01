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
endif()

ladybird_lib(LibSandbox sandbox)

target_link_libraries(LibSandbox PRIVATE LibCore)
