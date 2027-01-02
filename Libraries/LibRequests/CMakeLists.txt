set(SOURCES
    NetworkError.cpp
    Request.cpp
    RequestClient.cpp
    RequestControlClient.cpp
    ExportedRequest.cpp
    WebSocket.cpp
)

if (WIN32)
    list(APPEND SOURCES ReadStreamWindows.cpp)
endif()

set(GENERATED_SOURCES
    ../../Services/RequestServer/RequestClientEndpoint.h
    ../../Services/RequestServer/RequestServerControlClientEndpoint.h
    ../../Services/RequestServer/RequestServerControlEndpoint.h
    ../../Services/RequestServer/RequestServerEndpoint.h
)

compile_ipc(CacheSizes.ipc CacheSizesCodecs.h)
compile_ipc(NetworkUsage.ipc NetworkUsageCodecs.h)
compile_ipc(RequestTimingInfo.ipc RequestTimingInfoCodecs.h)
compile_ipc(${LADYBIRD_SOURCE_DIR}/Services/RequestServer/RequestClient.ipc ${CMAKE_BINARY_DIR}/Services/RequestServer/RequestClientEndpoint.h)
compile_ipc(${LADYBIRD_SOURCE_DIR}/Services/RequestServer/RequestServer.ipc ${CMAKE_BINARY_DIR}/Services/RequestServer/RequestServerEndpoint.h)
compile_ipc(${LADYBIRD_SOURCE_DIR}/Services/RequestServer/RequestServerControlClient.ipc ${CMAKE_BINARY_DIR}/Services/RequestServer/RequestServerControlClientEndpoint.h)
compile_ipc(${LADYBIRD_SOURCE_DIR}/Services/RequestServer/RequestServerControl.ipc ${CMAKE_BINARY_DIR}/Services/RequestServer/RequestServerControlEndpoint.h)

ladybird_lib(LibRequests requests)
target_link_libraries(LibRequests PRIVATE LibCore LibHTTP LibIPC LibThreading LibURL)
