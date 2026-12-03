set(SOURCES
    AIA.cpp
    AlternativeServices.cpp
    CertificateExceptions.cpp
    ConnectionFromClient.cpp
    ControlConnectionFromClient.cpp
    CURL.cpp
    DNSStreamCurl.cpp
    Request.cpp
    Resolver.cpp
    ResourceSubstitutionMap.cpp
    WebSocketImplCurl.cpp
)

if (WIN32)
    list(APPEND SOURCES RequestPipeWindows.cpp)
else()
    list(APPEND SOURCES RequestPipe.cpp)
endif()

if (LINUX)
    list(APPEND SOURCES SandboxLinux.cpp)
elseif (APPLE)
    list(APPEND SOURCES SandboxMacOS.cpp SystemTrustMacOS.cpp)
elseif (WIN32)
    list(APPEND SOURCES SystemTrustWindows.cpp)
endif()

set(GENERATED_SOURCES
    RequestClientEndpoint.h
    RequestServerControlClientEndpoint.h
    RequestServerControlEndpoint.h
    RequestServerEndpoint.h
)

add_library(requestserverservice STATIC ${SOURCES} ${GENERATED_SOURCES})
ladybird_generated_sources(requestserverservice)

add_executable(RequestServer main.cpp)

target_include_directories(requestserverservice PRIVATE ${CMAKE_CURRENT_BINARY_DIR}/../..)
target_include_directories(requestserverservice PRIVATE ${LADYBIRD_SOURCE_DIR}/Services/)

target_link_libraries(RequestServer PRIVATE requestserverservice LibFileSystem)
target_link_libraries(requestserverservice PUBLIC LibCore LibDNS LibHTTP LibIPC LibMain LibPlatformFeatures LibRequests LibSandbox LibWebSocket LibURL LibTextCodec CURL::libcurl)
if (APPLE)
    target_link_libraries(requestserverservice PRIVATE "-framework CoreFoundation" "-framework Security")
endif()
target_link_libraries(requestserverservice PRIVATE OpenSSL::Crypto OpenSSL::SSL)

if (WIN32)
    ladybird_windows_bin(RequestServer CONSOLE)
    # The certificates that the system trusts are read from its certificate stores.
    target_link_libraries(requestserverservice PRIVATE crypt32)
endif()

if (${CMAKE_SYSTEM_NAME} MATCHES "SunOS")
    # Solaris has socket and networking related functions in two extra libraries
    target_link_libraries(requestserverservice PUBLIC nsl socket)
endif()
if (HAIKU)
    # Haiku has networking related functions in the network library
    target_link_libraries(RequestServer PRIVATE network)
endif()

set_target_properties(RequestServer PROPERTIES OUTPUT_NAME ladybird-net)
ladybird_sign_helper_process(RequestServer)
