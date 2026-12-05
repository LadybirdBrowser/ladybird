set(SOURCES
    Thread.cpp
    ThreadPool.cpp
)

if (WIN32)
    list(APPEND SOURCES ThreadWindows.cpp)
else()
    list(APPEND SOURCES ThreadPOSIX.cpp)
endif()

ladybird_lib(LibThreading threading)
target_link_libraries(LibThreading PRIVATE LibCore)
