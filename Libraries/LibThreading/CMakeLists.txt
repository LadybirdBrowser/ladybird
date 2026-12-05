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

if (WIN32)
    target_include_directories(LibThreading PUBLIC $<BUILD_INTERFACE:${PTHREAD_INCLUDE_DIR}>)
    target_link_libraries(LibThreading PUBLIC ${PTHREAD_LIBRARY})
endif()
